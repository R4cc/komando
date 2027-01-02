//! At a sudo prompt, offer the password the SSH Session signed in with: a hint appears after
//! the prompt, and pressing Enter types the password. Any other key dismisses the hint and goes
//! to the shell as usual.
//!
//! Only the Host's own sign-in password is offered (never a Jump Host's), only when the prompt
//! asks for the user Komando signed in as, and only after the user presses Enter. That server
//! already received this password when Komando signed in. A prompt may come from elsewhere
//! though, after `ssh other-host` in the shell, and nothing in the output tells: so the hint
//! names whose password Enter sends, for the user to compare.

use std::sync::OnceLock;

use regex::Regex;
use zeroize::Zeroizing;

/// Erases the hint: the cursor sits where the hint begins, so clear to the end of the line.
pub(crate) const CLEAR: &[u8] = b"\x1b[K";

/// The hint for the password of `account` ("ana@web01") in `color` (SGR), from widest to
/// narrowest. Drawn after saving the cursor and followed by restoring it, so the cursor stays at
/// the prompt.
fn hints(account: &str, color: &str) -> [String; 2] {
    [
        format!("\x1b[0m \x1b[7;{color}m Komando \x1b[0m \x1b[{color}mEnter sends your password for {account}\x1b[0m"),
        format!("\x1b[0m \x1b[{color}mEnter: password for {account}\x1b[0m"),
    ]
}

/// How many columns a hint takes. A character outside ASCII counts as two, which is the most it
/// can take.
fn columns(hint: &str) -> usize {
    strip_visible_sgr(hint).map_or(usize::MAX, |text| text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum())
}

/// The most of the current line kept for matching; a sudo prompt is far shorter.
const TAIL_LIMIT: usize = 256;

/// sudo's password prompt in the languages it ships, with the user it asks for (sudo-rs does
/// not name one). As in the translations sudo comes with.
fn prompts() -> &'static [Regex] {
    static PROMPTS: OnceLock<Vec<Regex>> = OnceLock::new();
    PROMPTS.get_or_init(|| {
        [
            r"^\[sudo\] password for ([^:]+):\s*$",
            r"^\[sudo\] Passwort für ([^:]+):\s*$",
            r"^\[sudo\] Mot de passe de ([^:]+?)\s*:\s*$",
            r"^\[sudo\] [Cc]ontraseña para ([^:]+):\s*$",
            r"^\[sudo\] [Ss]enha para ([^:]+):\s*$",
            r"^\[sudo\] [Pp]assword di ([^:]+):\s*$",
            r"^\[sudo\] (\S+) 的密码[：:]\s*$",
            r"^\[sudo\] (\S+) 的密碼[：:]\s*$",
            r"^\[sudo\] (\S+) のパスワード[：:]\s*$",
            r"^\[sudo\] (\S+) 암호[：:]\s*$",
            r"^\[sudo\] пароль для ([^:]+):\s*$",
            r"^\[sudo\] hasło użytkownika ([^:]+):\s*$",
            r"^\[sudo\] (\S+) için parola:\s*$",
            r"^\[sudo\] [Hh]eslo pro ([^:]+):\s*$",
            r"^\[sudo\] lösenord för ([^:]+):\s*$",
            r"^\[sudo\] adgangskode for ([^:]+):\s*$",
            r"^\[sudo\] kata sandi untuk ([^:]+):\s*$",
            r"^\[sudo\] пароль до ([^:]+):\s*$",
            r"^\[sudo\] lozinka za ([^:]+):\s*$",
            r"^\[sudo\] wachtwoord voor ([^:]+):\s*$",
            r"^\[sudo\] passord for ([^:]+):\s*$",
            r"^\[sudo\] heslo pre používateľa ([^:]+):\s*$",
            r"^\[sudo\] parola pentru ([^:]+):\s*$",
            r"^\[sudo\] (\S+)-käyttäjän salasana:\s*$",
            r"^\[sudo\] (\S+) jelszava:\s*$",
            r"^\[sudo\] contrasenya per a ([^:]+):\s*$",
            r"^\[sudo\] mật khẩu dành cho ([^:]+):\s*$",
            // sudo-rs: "[sudo: authenticate] Password:"
            r"^\[sudo: authenticate\] .+?[：:]\s*$",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("sudo prompt pattern"))
        .collect()
    })
}

/// Strip only visible SGR styling (`\x1b[...m` without conceal/SGR 8). Any other escape
/// sequence (cursor moves, erases, OSC/DCS, or SGR 8 hidden text) returns `None` so remote
/// output cannot spoof an invisible or erased sudo prompt.
fn strip_visible_sgr(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if bytes.get(i + 1) != Some(&b'[') {
                return None;
            }
            let start = i + 2;
            let mut j = start;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';' || bytes[j] == b':') {
                j += 1;
            }
            if bytes.get(j) != Some(&b'm') {
                return None;
            }
            // Reject SGR 8 (conceal/invisible text).
            let params = &input[start..j];
            if params.split(';').any(|p| p == "8") {
                return None;
            }
            i = j + 1;
            continue;
        }
        let ch = input[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    Some(out)
}

/// Watches an SSH Session's output for sudo prompts and its input for the answer.
pub(crate) struct SudoPassword {
    user: String,
    /// Whose password it is, as the hint names it: "ana@web01".
    account: String,
    password: Zeroizing<String>,
    /// The end of the output's current line.
    tail: Vec<u8>,
    /// The hint is on screen: Enter types the password.
    offered: bool,
    /// The password was typed for the user and they have not pressed a key since. A sudo
    /// prompt now means it was wrong, so it is not offered again.
    just_used: bool,
}

/// What to do with a key the user pressed.
pub(crate) struct Typed {
    /// Erase the hint first.
    pub clear: bool,
    /// What to send to the shell.
    pub send: Zeroizing<Vec<u8>>,
}

impl SudoPassword {
    pub(crate) fn new(user: String, address: &str, password: Zeroizing<String>) -> Self {
        let account = format!("{user}@{address}").chars().filter(|c| !crate::text::is_bidi_or_control(*c)).collect();
        Self { user, account, password, tail: Vec::new(), offered: false, just_used: false }
    }

    /// Output is about to be shown: take the hint away first if it is up. Returns whether it
    /// must be erased.
    pub(crate) fn output_arrives(&mut self) -> bool {
        std::mem::take(&mut self.offered)
    }

    /// Output was shown. Returns whether it ended in a sudo prompt for the signed-in user
    /// that the password should be offered for.
    pub(crate) fn output_shown(&mut self, data: &[u8]) -> bool {
        self.append_tail(data);
        self.matches_tail()
    }

    /// Output was shown as a batch of slices. Only the trailing bytes of the current line (at
    /// most [`TAIL_LIMIT`]) are inspected, so large floods cost O(1) work and bounded memory.
    pub(crate) fn output_shown_slices(&mut self, slices: &[&[u8]]) -> bool {
        let mut remaining = TAIL_LIMIT;
        let mut first = slices.len();
        for (i, slice) in slices.iter().enumerate().rev() {
            if slice.is_empty() {
                continue;
            }
            first = i;
            let window = &slice[slice.len().saturating_sub(remaining)..];
            if window.contains(&b'\n') || slice.len() >= remaining {
                break;
            }
            remaining -= slice.len();
        }
        for slice in &slices[first..] {
            self.append_tail(slice);
        }
        self.matches_tail()
    }

    /// Keep at most the last `TAIL_LIMIT` bytes of the current line from `data`, without
    /// scanning further back or letting `self.tail` grow past `TAIL_LIMIT`.
    fn append_tail(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let window = &data[data.len().saturating_sub(TAIL_LIMIT)..];
        if let Some(newline) = window.iter().rposition(|&b| b == b'\n') {
            self.tail.clear();
            self.tail.extend_from_slice(&window[newline + 1..]);
            return;
        }
        if data.len() >= TAIL_LIMIT {
            self.tail.clear();
            self.tail.extend_from_slice(window);
            return;
        }
        let keep = TAIL_LIMIT - data.len();
        if self.tail.len() > keep {
            self.tail.drain(..self.tail.len() - keep);
        }
        self.tail.extend_from_slice(data);
    }

    fn matches_tail(&self) -> bool {
        if self.just_used || !self.tail.windows(5).any(|w| w == b"[sudo") {
            return false;
        }
        let line = String::from_utf8_lossy(&self.tail);
        // A line redrawn in place: only what follows the last carriage return is on screen.
        let line = line.rsplit('\r').next().unwrap_or_default();
        let Some(line) = strip_visible_sgr(line) else {
            return false;
        };
        prompts().iter().find_map(|p| p.captures(&line)).is_some_and(|found| match found.get(1) {
            Some(user) => user.as_str().trim() == self.user,
            None => true,
        })
    }

    /// The hint that fits in `room` columns, in `color`, if one does; showing it offers the
    /// password.
    pub(crate) fn offer(&mut self, room: usize, color: &str) -> Option<String> {
        let hint = hints(&self.account, color).into_iter().find(|hint| columns(hint) <= room)?;
        self.offered = true;
        Some(format!("\x1b7{hint}\x1b8"))
    }

    /// A key (or paste) from the user.
    pub(crate) fn typed(&mut self, bytes: Vec<u8>) -> Typed {
        // Focus reports are not keys: the hint stays.
        if bytes == b"\x1b[I" || bytes == b"\x1b[O" {
            return Typed { clear: false, send: Zeroizing::new(bytes) };
        }
        let clear = std::mem::take(&mut self.offered);
        self.just_used = false;
        if clear && bytes == b"\r" {
            self.just_used = true;
            let mut send = Zeroizing::new(Vec::with_capacity(self.password.len() + 1));
            send.extend_from_slice(self.password.as_bytes());
            send.push(b'\r');
            return Typed { clear, send };
        }
        Typed { clear, send: Zeroizing::new(bytes) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sudo() -> SudoPassword {
        SudoPassword::new("ana".into(), "web01", Zeroizing::new("hunter2".into()))
    }

    #[test]
    fn recognizes_sudo_prompts_for_the_signed_in_user() {
        for prompt in [
            "[sudo] password for ana: ",
            "[sudo] Passwort für ana: ",
            "[sudo] Mot de passe de ana : ",
            "[sudo] ana 的密码：",
            "[sudo] wachtwoord voor ana: ",
            "[sudo] passord for ana: ",
            "[sudo] heslo pre používateľa ana: ",
            "[sudo] parola pentru ana: ",
            "[sudo] ana-käyttäjän salasana: ",
            "[sudo] ana jelszava: ",
            "[sudo] contrasenya per a ana: ",
            "[sudo] mật khẩu dành cho ana: ",
            "[sudo: authenticate] Password: ",
        ] {
            assert!(sudo().output_shown(format!("$ sudo ls\r\n{prompt}").as_bytes()), "{prompt}");
        }
    }

    #[test]
    fn ignores_other_users_and_other_text() {
        assert!(!sudo().output_shown(b"[sudo] password for bob: "));
        assert!(!sudo().output_shown("[sudo] bob-käyttäjän salasana: ".as_bytes()));
        assert!(!sudo().output_shown(b"Password: "));
        assert!(!sudo().output_shown(b"echo '[sudo] password for ana: '\r\nnext line"));
        // The prompt was already answered: the line moved on.
        assert!(!sudo().output_shown(b"[sudo] password for ana: \r\n"));
        // Concealed (SGR 8) or erased/cursor-moved prompts must never arm Enter.
        assert!(!sudo().output_shown(b"\x1b[8m[sudo] password for ana: \x1b[0m"));
        assert!(!sudo().output_shown(b"[sudo] password for ana: \x1b[2K"));
        assert!(!sudo().output_shown(b"\x1b[1A[sudo] password for ana: "));
    }

    #[test]
    fn finds_a_prompt_split_across_chunks_and_with_colors() {
        let mut s = sudo();
        assert!(!s.output_shown(b"output\r\n[sudo] pass"));
        assert!(s.output_shown(b"word for ana: "));
        assert!(sudo().output_shown(b"\x1b[1m[sudo] password for ana:\x1b[0m "));
    }

    #[test]
    fn enter_types_the_password_once_offered() {
        let mut s = sudo();
        // Not offered yet: Enter is just Enter.
        let typed = s.typed(b"\r".to_vec());
        assert!(!typed.clear);
        assert_eq!(&*typed.send, b"\r");

        assert!(s.output_shown(b"[sudo] password for ana: "));
        assert!(s.offer(80, "90").is_some());
        let typed = s.typed(b"\r".to_vec());
        assert!(typed.clear);
        assert_eq!(&*typed.send, b"hunter2\r");
        // The hint is gone; the next Enter is an Enter again.
        assert_eq!(&*s.typed(b"\r".to_vec()).send, b"\r");
    }

    #[test]
    fn another_key_dismisses_the_hint() {
        let mut s = sudo();
        assert!(s.output_shown(b"[sudo] password for ana: "));
        s.offer(80, "90");
        assert!(!s.typed(b"\x1b[I".to_vec()).clear, "focus reports leave the hint");
        let typed = s.typed(b"x".to_vec());
        assert!(typed.clear);
        assert_eq!(&*typed.send, b"x");
        assert!(!s.typed(b"\r".to_vec()).clear);
    }

    #[test]
    fn output_takes_the_hint_away() {
        let mut s = sudo();
        assert!(s.output_shown(b"[sudo] password for ana: "));
        s.offer(80, "90");
        assert!(s.output_arrives());
        assert!(!s.output_arrives());
        assert_eq!(&*s.typed(b"\r".to_vec()).send, b"\r");
    }

    #[test]
    fn a_rejected_password_is_not_offered_again() {
        let mut s = sudo();
        assert!(s.output_shown(b"[sudo] password for ana: "));
        s.offer(80, "90");
        s.typed(b"\r".to_vec());
        assert!(!s.output_shown(b"\r\nSorry, try again.\r\n[sudo] password for ana: "));
        // Once the user types something, later prompts are offered again.
        s.typed(b"x".to_vec());
        assert!(s.output_shown(b"\r\n[sudo] password for ana: "));
    }

    #[test]
    fn hint_widths_are_right() {
        assert_eq!(hints("ana@web01", "90").map(|hint| columns(&hint)), [50, 30]);
        // Named whole or not offered: a cut-off name could be another host's.
        let mut s = sudo();
        assert!(s.offer(49, "90").unwrap().contains("Enter: password for ana@web01"));
        assert!(s.offer(29, "90").is_none());
    }

    #[test]
    fn large_flood_keeps_tail_bounded_and_slices_match_contiguous() {
        let mut s = sudo();
        // A 256 KiB line with no newlines must not grow `tail` past TAIL_LIMIT.
        let flood = vec![b'a'; 256 * 1024];
        assert!(!s.output_shown(&flood));
        assert!(s.tail.len() <= TAIL_LIMIT);
        assert!(s.tail.capacity() <= TAIL_LIMIT * 2, "tail retained {} bytes", s.tail.capacity());

        // Multi-slice batch ending in a split prompt after a flood.
        let mut s_slices = sudo();
        let mut s_flat = sudo();
        let parts: [&[u8]; 4] = [&flood[..64 * 1024], b"noise\r\n[sudo] pass", b"word ", b"for ana: "];
        let mut flat = Vec::new();
        for p in parts {
            flat.extend_from_slice(p);
        }
        assert_eq!(s_slices.output_shown_slices(&parts), s_flat.output_shown(&flat));
        assert!(s_slices.output_shown_slices(&parts));
        assert!(s_slices.tail.capacity() <= TAIL_LIMIT * 2);
    }

    #[test]
    fn the_hint_fits_the_room_left_on_the_line() {
        let mut s = sudo();
        assert!(s.offer(80, "90").unwrap().contains("Enter sends your password for ana@web01"));
        assert!(s.offer(30, "90").unwrap().contains("Enter: password for ana@web01"));
        let mut s = sudo();
        assert!(s.offer(10, "90").is_none());
        assert!(!s.output_arrives(), "nothing offered, nothing to erase");
    }

    /// Fuzzed: output and keys interleaved (a 0xF8 byte switches between them). The password
    /// is only ever typed whole, for one Enter, right after the hint was offered.
    #[test]
    fn fuzz_prompts_and_keys() {
        let seed = b"$ sudo ls\r\n[sudo] password for ana: \xf8\r\xf8\r\nSorry, try again.\r\n[sudo] password for ana: \xf8x\xf8\x1b[1m[sudo] Passwort f\xc3\xbcr ana:\x1b[0m \xf8\r";
        let dictionary: &[&[u8]] = &[b"\xf8", b"\xf8\r\xf8", b"[sudo] password for ana: ", b"[sudo: authenticate] Password: ", b"\r", b"\n", b"\x1b[K", b"\x1b[31m", b"\x1b[I", b"[sudo", "\u{ff1a}".as_bytes(), b"ana"];
        crate::fuzz::run("sudo prompts", &[seed], dictionary, |input| {
            let mut s = sudo();
            let mut offered = false;
            for (i, part) in input.split(|b| *b == 0xf8).enumerate() {
                if i % 2 == 0 {
                    if s.output_arrives() {
                        offered = false;
                    }
                    if s.output_shown(part) {
                        offered = s.offer(1 + part.len() % 120, "90").is_some();
                    }
                } else {
                    let was_offered = offered;
                    let typed = s.typed(part.to_vec());
                    if part != b"\x1b[I" && part != b"\x1b[O" {
                        offered = false;
                    }
                    let leaked = typed.send.windows(7).any(|w| w == b"hunter2");
                    if leaked {
                        assert!(was_offered && part == b"\r" && &*typed.send == b"hunter2\r", "the password went out for {part:?}");
                    }
                }
            }
        });
    }
}
