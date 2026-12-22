//! Small wording and formatting helpers shared by the windows and by code that has none.

/// `n` and a count noun with a plain plural: "1 host", "3 hosts".
pub fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

/// Search for an already lowercased query without allocating a copy of each ASCII candidate.
pub(crate) fn contains_ignore_case(text: &str, needle: &str) -> bool {
    let Some((&first, rest)) = needle.as_bytes().split_first() else { return true };
    if text.is_ascii() {
        return text.as_bytes().windows(needle.len())
            .any(|w| w[0].to_ascii_lowercase() == first && w[1..].eq_ignore_ascii_case(rest));
    }
    text.to_lowercase().contains(needle)
}

/// Unix seconds as a local date and time, "2026-11-25 14:03". `None` for a time past what a
/// date can hold.
pub fn local_date_time(unix: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(unix, 0).map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
}

/// Whether `text` matches `pattern`, where `*` is any run of characters and `?` any one.
/// Case-sensitive: callers that ignore case lowercase both sides first.
pub fn wildcard(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        // A `*` is always a wildcard, even where the text has a `*` too.
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// `bytes` in lowercase hex, two digits each.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Control characters, Unicode bidirectional formatting characters (which can visually disguise
/// commands or filenames), and Unicode line/paragraph separators.
pub fn is_bidi_or_control(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// Whether `address` can name one host: no spaces, control characters or line breaks, and
/// nothing `known_hosts` reads as more than a name (a list, a pattern, a comment, a hashed name
/// or a marker). An address from someone else's file goes into that file once its key is
/// trusted, and a Jump Host may connect to whatever it says.
pub fn names_one_host(address: &str) -> bool {
    !address.is_empty()
        && !address.starts_with(['!', '|', '#', '@'])
        && !address.chars().any(|c| c.is_whitespace() || is_bidi_or_control(c) || matches!(c, ',' | '*' | '?'))
}

/// Read at most `max_bytes` from `path`, refusing larger files before allocating them.
pub fn read_bounded(path: &std::path::Path, max_bytes: u64) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    anyhow::ensure!(meta.is_file(), "not a regular file");
    anyhow::ensure!(meta.len() <= max_bytes, "file is larger than {} MiB", max_bytes / (1024 * 1024));
    let mut bytes = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= max_bytes, "file is larger than {} MiB", max_bytes / (1024 * 1024));
    Ok(bytes)
}

/// Read at most `max_bytes` of UTF-8 text from `path`.
pub fn read_string_bounded(path: &std::path::Path, max_bytes: u64) -> anyhow::Result<String> {
    let bytes = read_bounded(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("file is not valid UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::wildcard;

    #[test]
    fn wildcards_match_as_globs_do() {
        assert!(wildcard("*.example.com", "web.example.com"));
        assert!(wildcard("web-??", "web-01"));
        assert!(!wildcard("web-??", "web-1"));
        assert!(wildcard("a*b*c", "aXbYc"));
        assert!(!wildcard("a*b", "ac"));
        assert!(wildcard("*", ""));
        assert!(!wildcard("", "x"));
    }

    #[test]
    fn a_star_in_the_text_does_not_stop_a_star_in_the_pattern() {
        // A `*` in the pattern used to be taken literally where the text had one too.
        assert!(wildcard("*", "*x"));
        assert!(wildcard("a*c", "a*xc"));
        assert!(wildcard("*.conf", "*.d.conf"));
        assert!(!wildcard("*.conf", "*.d.cnf"));
    }
}
