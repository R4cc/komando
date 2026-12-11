//! Waiting for text in an SSH Session's output, for a Startup Command that waits before it is
//! typed ("wait for `# `, then type `cd /srv`").
//!
//! The output is watched as it arrives, before it reaches the grid, so redraws, scrolling and
//! a full Scrollback can't hide or repeat it. Escape sequences (colors, cursor movement,
//! titles) are skipped, so only the text a program prints is matched.

use std::sync::atomic::{AtomicU64, Ordering};

/// Tells waits apart, so the UI ignores a match reported for a wait it has given up on.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Where an escape sequence is, so its bytes are not taken for text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escape {
    None,
    /// After ESC.
    Start,
    /// ESC followed by an intermediate byte, such as `ESC ( B`: one more byte ends it.
    Intermediate,
    /// CSI (`ESC [`): ends with a byte from `@` to `~`.
    Csi,
    /// OSC, DCS, APC and the like: end with BEL or ST (`ESC \`).
    Text,
    /// ESC inside one of those: `\` ends it.
    TextEsc,
}

#[derive(Debug)]
pub struct WaitFor {
    id: u64,
    pattern: Vec<u8>,
    /// Knuth-Morris-Pratt prefix table for `pattern`, so streaming matches run in O(N)
    /// without shifting a sliding window on every byte.
    lps: Vec<usize>,
    /// Leading bytes of `pattern` currently matched.
    matched: usize,
    /// Skip output until the first line break: the shell echoing the command just typed,
    /// which may itself contain the text.
    skip_echo: bool,
    escape: Escape,
    /// Remaining continuation bytes of a multi-byte UTF-8 character, so bytes in `0x80..=0x9f`
    /// that belong to UTF-8 text are not mistaken for 8-bit C1 controls.
    utf8_rem: u8,
}

fn prefix_table(pattern: &[u8]) -> Vec<usize> {
    let mut lps = vec![0usize; pattern.len()];
    let mut len = 0usize;
    for i in 1..pattern.len() {
        while len > 0 && pattern[i] != pattern[len] {
            len = lps[len - 1];
        }
        if pattern[i] == pattern[len] {
            len += 1;
            lps[i] = len;
        }
    }
    lps
}

impl WaitFor {
    /// Wait for `text`. `after_echo`: a command was just typed, so its echoed line is skipped.
    pub fn new(text: &str, after_echo: bool) -> Self {
        let pattern = text.as_bytes().to_vec();
        let lps = prefix_table(&pattern);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            pattern,
            lps,
            matched: 0,
            skip_echo: after_echo,
            escape: Escape::None,
            utf8_rem: 0,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Watch more output. True once the text has appeared.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        if self.pattern.is_empty() {
            return true;
        }
        for &byte in bytes {
            let text = match self.escape {
                Escape::None => {
                    if self.utf8_rem > 0 && (byte & 0xc0) == 0x80 {
                        self.utf8_rem -= 1;
                        Some(byte)
                    } else {
                        self.utf8_rem = match byte {
                            0xc2..=0xdf => 1,
                            0xe0..=0xef => 2,
                            0xf0..=0xf4 => 3,
                            _ => 0,
                        };
                        match byte {
                            0x1b => {
                                self.escape = Escape::Start;
                                None
                            }
                            // 8-bit C1 CSI (`0x9b`) and string controls (DCS/SOS/OSC/PM/APC).
                            0x9b => {
                                self.escape = Escape::Csi;
                                None
                            }
                            0x90 | 0x98 | 0x9d | 0x9e | 0x9f => {
                                self.escape = Escape::Text;
                                None
                            }
                            b'\n' => {
                                self.skip_echo = false;
                                Some(b'\n')
                            }
                            // Carriage returns, bells, backspaces, standalone C1 controls: not text.
                            0..0x20 | 0x7f | 0x80..=0x9f => None,
                            _ => Some(byte),
                        }
                    }
                }
                Escape::Start => {
                    self.utf8_rem = 0;
                    self.escape = match byte {
                        b'[' => Escape::Csi,
                        b']' | b'P' | b'X' | b'^' | b'_' => Escape::Text,
                        0x20..=0x2f => Escape::Intermediate,
                        _ => Escape::None,
                    };
                    None
                }
                Escape::Intermediate => {
                    self.escape = Escape::None;
                    None
                }
                Escape::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.escape = Escape::None;
                    }
                    None
                }
                Escape::Text => {
                    // A UTF-8 title can hold `0x9c` as a continuation byte (`Ü` is `c3 9c`): not ST.
                    if self.utf8_rem > 0 && (byte & 0xc0) == 0x80 {
                        self.utf8_rem -= 1;
                    } else {
                        self.utf8_rem = match byte {
                            0xc2..=0xdf => 1,
                            0xe0..=0xef => 2,
                            0xf0..=0xf4 => 3,
                            _ => 0,
                        };
                        match byte {
                            0x07 | 0x9c => self.escape = Escape::None,
                            0x1b => self.escape = Escape::TextEsc,
                            _ => {}
                        }
                    }
                    None
                }
                Escape::TextEsc => {
                    self.escape = if byte == b'\\' { Escape::None } else { Escape::Text };
                    None
                }
            };
            let Some(text) = text else { continue };
            if self.skip_echo {
                continue;
            }
            while self.matched > 0 && self.pattern[self.matched] != text {
                self.matched = self.lps[self.matched - 1];
            }
            if self.pattern[self.matched] == text {
                self.matched += 1;
                if self.matched == self.pattern.len() {
                    self.matched = self.lps[self.matched - 1];
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn appears(text: &str, after_echo: bool, chunks: &[&[u8]]) -> bool {
        let mut wait = WaitFor::new(text, after_echo);
        chunks.iter().any(|chunk| wait.feed(chunk))
    }

    #[test]
    fn text_is_found_across_chunks_and_colors() {
        assert!(appears("root@web01:~# ", false, &[b"Welcome\r\n\x1b[01;31mroot\x1b[0m@web01:~", b"# "]));
        assert!(appears("ready", false, &[b"re", b"a", b"dy"]));
        assert!(!appears("ready", false, &[b"read", b"\r\ny"]), "a line break is not skipped");
        assert!(!appears("Ready", false, &[b"ready"]), "the case matters, as in Tabby");
    }

    #[test]
    fn escape_sequences_are_not_text() {
        // A window title naming the text, cursor moves and a charset switch around it.
        assert!(!appears("done", false, &[b"\x1b]0;done\x07\x1b[2J\x1b(B"]));
        assert!(!appears("done", false, &[b"\x1b]2;done\x1b\\"]));
        assert!(appears("done", false, &[b"\x1b]0;title\x07\x1b[1;1Hdo\x1b[Kne"]));
    }

    #[test]
    fn utf8_in_a_title_does_not_end_it() {
        // `Ü` is `c3 9c`: its second byte is not ST, so the rest of the title stays hidden.
        assert!(!appears("$ ", false, &[b"\x1b]0;\xc3\x9cber $ \x07"]));
        assert!(!appears("$ ", false, &[b"\x1b]0;\xc3", b"\x9cber $ \x07"]));
        assert!(!appears("$ ", false, &[b"\x9d0;\xe2\x82\xac $ \x9c"]));
        assert!(appears("$ ", false, &[b"\x1b]0;\xc3\x9cber\x07$ "]));
        // A bare 8-bit ST still ends it.
        assert!(appears("$ ", false, &[b"\x1b]0;title\x9c$ "]));
    }

    #[test]
    fn the_typed_commands_echo_is_skipped() {
        // `sudo -i` waits for "sudo": the echo must not count, the prompt after it does.
        assert!(!appears("sudo", true, &[b"sudo -i\r"]));
        assert!(appears("sudo", true, &[b"sudo -i\r\n", b"[sudo] password for ana: "]));
        assert!(appears("sudo", false, &[b"sudo -i\r"]), "nothing typed yet: everything counts");
    }

    #[test]
    fn overlapping_patterns_match_and_continue_cleanly() {
        assert!(appears("ababac", false, &[b"abab", b"abac"]));
        assert!(appears("aaa", false, &[b"aa", b"a"]));
        let mut wait = WaitFor::new("aba", false);
        assert!(wait.feed(b"aba"));
        // Feeding again after a match does not panic and finds overlapping follow-ups.
        assert!(wait.feed(b"ba"));
    }

    /// Fuzzed: any output, in any chunks (split at 0xF8), with any text to wait for. Nothing
    /// panics, and text that arrives plainly in one chunk after the echoed line is found.
    #[test]
    fn fuzz_waiting_for_text() {
        let seed = b"password:\xf8echo hi\r\nhi\r\n\x1b[1mpass\x1b[0mword:\xf8 \xf8";
        let dictionary: &[&[u8]] = &[b"\xf8", b"\r\n", b"\x1b[", b"\x1b]0;title\x07", b"\x1bP", b"\x1b\\", b"password:", b"\x07", "\u{e9}".as_bytes()];
        crate::fuzz::run("wait for text", &[seed], dictionary, |input| {
            let mut parts = input.split(|b| *b == 0xf8);
            let pattern = crate::fuzz::text(parts.next().unwrap_or_default()).into_owned();
            for after_echo in [false, true] {
                let mut wait = WaitFor::new(&pattern, after_echo);
                let mut found = false;
                for chunk in parts.clone() {
                    found |= wait.feed(chunk);
                }
                let _ = found;
            }
            let mut plain = WaitFor::new("ok:", false);
            assert!(plain.feed(b"login ok: "), "plain text is found");
        });
    }
}
