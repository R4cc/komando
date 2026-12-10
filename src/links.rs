//! Links in terminal output that open in the browser.
//!
//! Only text that says it is a link counts: a web address with its scheme (`http://`,
//! `https://`, `ftp://`). Bare host names and IP addresses in logs are left alone, since most
//! of them aren't meant to be opened. Programs can also mark text as a link themselves (OSC 8);
//! those open when their address has one of the same schemes.

use std::ops::Range;

/// The schemes a link may start with, lower case.
const SCHEMES: [&str; 3] = ["https://", "http://", "ftp://"];

/// Whether `url` is an address Komando opens: one of `SCHEMES` followed by a valid URL body
/// with no whitespace, control characters, or shell/URI delimiters.
pub fn is_openable(url: &str) -> bool {
    let url = url.trim();
    let Some(rest) = SCHEMES.iter().find_map(|scheme| {
        (url.len() > scheme.len() && url.as_bytes()[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes()))
            .then(|| &url[scheme.len()..])
    }) else {
        return false;
    };
    !rest.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '{' | '}' | '|' | '\\' | '^'))
}

/// The link in `line` covering byte `at`, if any: its byte range in `line`.
pub fn link_at(line: &str, at: usize) -> Option<Range<usize>> {
    let mut hit = None;
    each_link(line, |range| {
        if range.contains(&at) {
            hit = Some(range);
            return false;
        }
        range.start <= at
    });
    hit
}

/// Every link in `line`, as byte ranges, in order.
pub fn links(line: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    each_link(line, |range| {
        found.push(range);
        true
    });
    found
}

/// Scan `line` for links without allocating a lowercase copy, stopping once `visit` returns false.
fn each_link(line: &str, mut visit: impl FnMut(Range<usize>) -> bool) {
    let bytes = line.as_bytes();
    let mut from = 0;
    let mut search = 0;
    while search < line.len() {
        let Some(rel) = line[search..].find("://") else { break };
        let colon = search + rel;
        let scheme_end = colon + 3;
        let start = if colon >= from + 5 && bytes[colon - 5..colon].eq_ignore_ascii_case(b"https") {
            Some(colon - 5)
        } else if colon >= from + 4 && bytes[colon - 4..colon].eq_ignore_ascii_case(b"http") {
            Some(colon - 4)
        } else if colon >= from + 3 && bytes[colon - 3..colon].eq_ignore_ascii_case(b"ftp") {
            Some(colon - 3)
        } else {
            None
        };
        let Some(start) = start else {
            search = scheme_end;
            continue;
        };
        // "xhttp://" is not a link; "(http://", "'http://" and "=http://" are.
        let glued = line[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
        let end = scheme_end + url_len(&line[scheme_end..]);
        if !glued && end > scheme_end && !visit(start..end) {
            return;
        }
        from = end.max(scheme_end);
        search = from;
    }
}

/// How long the address after a scheme is: up to whitespace or a character that can't be in
/// one, without punctuation that ends the sentence around it, and without a closing bracket
/// it doesn't open.
fn url_len(rest: &str) -> usize {
    let mut end = rest
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '{' | '}' | '|' | '\\' | '^'))
        .map_or(rest.len(), |(i, _)| i);
    // Count brackets once in a single byte pass, and only if the tail actually ends with one,
    // so a long run of closing brackets takes linear time and plain URLs skip counting entirely.
    let mut brackets: Option<((usize, usize), (usize, usize))> = None;
    loop {
        let Some(last) = rest[..end].chars().next_back() else { return 0 };
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
            ')' | ']' => {
                let (round, square) = brackets.get_or_insert_with(|| {
                    let (mut lo, mut lc, mut so, mut sc) = (0usize, 0usize, 0usize, 0usize);
                    for &b in &rest.as_bytes()[..end] {
                        match b {
                            b'(' => lo += 1,
                            b')' => lc += 1,
                            b'[' => so += 1,
                            b']' => sc += 1,
                            _ => {}
                        }
                    }
                    ((lo, lc), (so, sc))
                });
                if last == ')' { round.0 < round.1 } else { square.0 < square.1 }
            }
            _ => false,
        };
        if !trim {
            return end;
        }
        if let Some((round, square)) = &mut brackets {
            match last {
                ')' => round.1 -= 1,
                ']' => square.1 -= 1,
                _ => {}
            }
        }
        end -= last.len_utf8();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(line: &str) -> Vec<&str> {
        links(line).into_iter().map(|r| &line[r]).collect()
    }

    #[test]
    fn finds_addresses_with_a_scheme() {
        assert_eq!(all("see https://example.com/docs?a=1&b=2#top now"), ["https://example.com/docs?a=1&b=2#top"]);
        assert_eq!(all("HTTP://Example.com and ftp://files.lan/pub"), ["HTTP://Example.com", "ftp://files.lan/pub"]);
        assert_eq!(all("http://10.0.0.5:8080/status"), ["http://10.0.0.5:8080/status"]);
        assert_eq!(all("http://[fe80::1]:80/"), ["http://[fe80::1]:80/"]);
    }

    #[test]
    fn leaves_bare_addresses_and_ips_alone() {
        assert!(all("Accepted publickey for ops from 10.0.0.5 port 51234").is_empty());
        assert!(all("connecting to example.com:443").is_empty());
        assert!(all("www.example.com").is_empty());
        assert!(all("https://").is_empty());
        assert!(all("xhttps://example.com").is_empty());
    }

    #[test]
    fn leaves_out_punctuation_around_it() {
        assert_eq!(all("Open https://example.com."), ["https://example.com"]);
        assert_eq!(all("(see https://example.com/a)"), ["https://example.com/a"]);
        assert_eq!(all("https://en.wikipedia.org/wiki/Rust_(language)."), ["https://en.wikipedia.org/wiki/Rust_(language)"]);
        assert_eq!(all("\"https://example.com/x\","), ["https://example.com/x"]);
        assert_eq!(all("<https://example.com>"), ["https://example.com"]);
        assert_eq!(all("url='https://example.com/q'"), ["https://example.com/q"]);
    }

    #[test]
    fn finds_the_link_under_a_spot() {
        let line = "a https://one.lan b http://two.lan";
        assert_eq!(link_at(line, 4).map(|r| &line[r]), Some("https://one.lan"));
        assert_eq!(link_at(line, 18), None);
        assert_eq!(link_at(line, line.len() - 1).map(|r| &line[r]), Some("http://two.lan"));
        // Non-web schemes before a web link and glued prefixes must not hide later links.
        let mixed = "foo://bar (https://a.lan) xhttp://bad Https://b.lan";
        assert_eq!(all(mixed), ["https://a.lan", "Https://b.lan"]);
        assert_eq!(link_at(mixed, 2), None);
        assert_eq!(link_at(mixed, mixed.len() - 1).map(|r| &mixed[r]), Some("Https://b.lan"));
    }

    #[test]
    fn only_web_schemes_open() {
        assert!(is_openable("https://example.com"));
        assert!(is_openable(" HTTP://x "));
        assert!(!is_openable("file:///etc/passwd"));
        assert!(!is_openable("javascript:alert(1)"));
        assert!(!is_openable("komando:command-mark"));
        assert!(!is_openable("http://"));
        assert!(!is_openable("https://example.com/a b"));
        assert!(!is_openable("https://example.com/\x1b]0;title"));
        assert!(!is_openable("https://example.com/\" --flag"));
    }

    /// Found by fuzzing (`fuzz::targets::fuzz_links_in_output`): closing brackets after an
    /// address were trimmed one at a time, each step counting every bracket again, so the time
    /// grew with the square of their number. The terminal looks a link up across up to 33
    /// rows, holding the terminal's lock, on pointer moves and on output while one is hovered:
    /// 6,600 brackets took 160 ms a lookup. The bound below is loose; it now takes well under
    /// a millisecond.
    #[test]
    fn closing_brackets_after_an_address_take_linear_time() {
        let line = format!("see https://example.com/a{}", "]".repeat(20_000));
        let started = std::time::Instant::now();
        assert_eq!(link_at(&line, 6).map(|r| &line[r]), Some("https://example.com/a"));
        assert!(started.elapsed() < std::time::Duration::from_millis(250), "took {:?}", started.elapsed());
    }

    /// `url_len` as it was before it counted brackets once: the reference it must agree with.
    fn url_len_reference(rest: &str) -> usize {
        let mut end = rest
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '{' | '}' | '|' | '\\' | '^'))
            .map_or(rest.len(), |(i, _)| i);
        loop {
            let Some(last) = rest[..end].chars().next_back() else { return 0 };
            let unopened = |open: char| rest[..end].matches(open).count() < rest[..end].matches(last).count();
            let trim = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
                ')' => unopened('('),
                ']' => unopened('['),
                _ => false,
            };
            if !trim {
                return end;
            }
            end -= last.len_utf8();
        }
    }

    /// Fuzzed: the faster `url_len` ends every address where the reference does.
    #[test]
    fn fuzz_url_len_matches_the_reference() {
        let seeds: &[&[u8]] = &[b"en.wikipedia.org/wiki/Rust_(language)).", b"[fe80::1]:80/a](b)]", b"x.lan/a'),;:!?*"];
        let dictionary: &[&[u8]] = &[b"(", b")", b"[", b"]", b".", b",", b"'", b"*", b"!", b"?", b";", b":", b" ", b"\"", "\u{e9}".as_bytes()];
        crate::fuzz::run("url_len", seeds, dictionary, |input| {
            let text = crate::fuzz::text(input);
            if text.len() > 4000 {
                return; // The reference is quadratic.
            }
            assert_eq!(url_len(&text), url_len_reference(&text), "{text:?}");
        });
    }
}
