//! Predictive Echo: what is typed at a shell prompt shows at once, dimmed, before the server's
//! echo comes back (docs/adr/0024-predictive-echo.md).
//!
//! Over SSH the shell on the server draws every typed character, so on a slow link each key
//! shows a round trip late. For the keys a line editor handles the same way everywhere
//! (characters, Backspace, Delete, Left, Right and moving by word, on the line being typed),
//! Komando works out what the shell will draw and draws that over the grid. The grid itself
//! only ever holds what the server sent: copying, search and the Command History never see a
//! guess.
//!
//! Each key's guess is the whole row as it should look once the shell has handled the key,
//! and where the cursor should be. When output comes, the row is compared with the guesses in
//! the columns they change. The newest guess the row now matches is how far the shell has got:
//! it and the ones before it are confirmed and go. A row that matches none of them, nor what it
//! showed before the first, means the guesses were wrong: all of them go. One that still shows
//! what it showed before keeps them, until they time out.
//!
//! How it behaves follows VS Code's terminal ("local echo"):
//! - Guesses are drawn dimmed until the shell's echo replaces them.
//! - Auto shows them once the echo has taken 30 ms or more (the median of the last 24 keys),
//!   and stops below 15 ms. Guesses are still made and checked meanwhile, to measure it.
//! - The first key on a line, and the first after a key that can't be guessed (Enter, Tab, Up,
//!   Ctrl+U…), is not drawn until the shell has echoed it: a password question echoes
//!   nothing, so nothing typed into one ever shows. After a key that can't be guessed nothing
//!   is guessed until its effect has reached the screen.
//! - Guesses never go left of where typing started on the row (into the prompt) nor right of
//!   the typed text.
//! - Nothing is guessed in full-screen programs, in a program whose title names vim, vi, nano
//!   or tmux, at a password question, or in a pager's `:` prompt.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;

use crate::model::PredictiveEcho;
use crate::session::password_prompt::asks_for_password;

/// In Auto, guesses show once the echo takes this long (VS Code's default threshold)…
const SHOW_AT: Duration = Duration::from_millis(30);
/// …and stop showing once it takes less than this.
const HIDE_BELOW: Duration = Duration::from_millis(15);
/// Keys whose outcome counts towards the echo time and how often guesses are right.
const SAMPLES: usize = 24;
/// Auto decides once this many keys have been checked…
const MIN_SAMPLES: usize = 6;
/// …and shows nothing while fewer than this share of guesses were right.
const MIN_ACCURACY: f64 = 0.3;
/// Guesses the shell hasn't echoed after this long, or half again the slowest echo seen if
/// that is longer (capped at [`MAX_TIMEOUT`] so a single blip doesn't freeze predictions),
/// are dropped.
const MIN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_TIMEOUT: Duration = Duration::from_secs(3);
/// A row that matches no guess may be in the middle of a redraw that arrives in two parts.
/// Guesses are hidden meanwhile, and dropped as wrong if it still matches none after this
/// (scaled up to [`MAX_MISMATCH_GRACE`] on high-RTT links).
const MISMATCH_GRACE: Duration = Duration::from_millis(150);
const MAX_MISMATCH_GRACE: Duration = Duration::from_millis(500);
/// Programs that take typing in a way of their own, recognized by their title (VS Code's list).
const EXCLUDED_PROGRAMS: [&str; 4] = ["vim", "vi", "nano", "tmux"];

/// A key whose effect on the line being typed can be worked out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Char(char),
    Backspace,
    Delete,
    Left,
    Right,
    WordLeft,
    WordRight,
}

/// The bytes of the keys that can be guessed. Alt+arrows are left out: bash doesn't bind them
/// and types part of the sequence instead.
const SEQUENCES: [(&[u8], Key); 10] = [
    (b"\x7f", Key::Backspace),
    (b"\x1b[3~", Key::Delete),
    (b"\x1b[D", Key::Left),
    (b"\x1bOD", Key::Left),
    (b"\x1b[C", Key::Right),
    (b"\x1bOC", Key::Right),
    (b"\x1b[1;5D", Key::WordLeft),
    (b"\x1bb", Key::WordLeft),
    (b"\x1b[1;5C", Key::WordRight),
    (b"\x1bf", Key::WordRight),
];

/// The keys in `bytes` up to the first that can't be guessed, and whether that was all of them.
fn keys(bytes: &[u8]) -> (Vec<Key>, bool) {
    let mut keys = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        // Alt+Backspace deletes a word: not one of these.
        if rest.starts_with(b"\x1b\x7f") {
            return (keys, false);
        }
        if let Some((sequence, key)) = SEQUENCES.iter().find(|(sequence, _)| rest.starts_with(sequence)) {
            keys.push(*key);
            rest = &rest[sequence.len()..];
            continue;
        }
        let len = match rest[0] {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        match rest.get(..len).and_then(|b| std::str::from_utf8(b).ok()).and_then(|s| s.chars().next()) {
            Some(c) if guessable(c) => {
                keys.push(Key::Char(c));
                rest = &rest[len..];
            }
            _ => return (keys, false),
        }
    }
    (keys, true)
}

/// Characters that take one cell and stand on their own: printable ASCII, the Latin letters with
/// accents, Greek and Cyrillic. Wide characters (CJK), combining marks and anything else are
/// left to the shell.
fn guessable(c: char) -> bool {
    matches!(
        c,
        ' '..='~' | '\u{a0}'..='\u{ac}' | '\u{ae}'..='\u{2ff}' | '\u{386}'..='\u{3ff}' | '\u{400}'..='\u{482}' | '\u{48a}'..='\u{52f}'
    )
}

/// Where a word move from `x` lands, as readline's forward-word and backward-word go: over
/// anything that isn't a letter or digit, then over the word.
fn word_target(text: &[char], x: usize, forward: bool) -> usize {
    let word = |c: char| c.is_alphanumeric();
    let mut in_word = false;
    if forward {
        let mut i = x;
        while i < text.len() {
            if word(text[i]) {
                in_word = true;
            } else if in_word {
                break;
            }
            i += 1;
        }
        i
    } else {
        let mut i = x;
        while i > 0 {
            if word(text[i - 1]) {
                in_word = true;
            } else if in_word {
                break;
            }
            i -= 1;
        }
        i
    }
}

/// How long echoes took (`Some`) or that a guess was wrong (`None`), for the last keys.
#[derive(Default)]
struct Stats {
    samples: VecDeque<Option<Duration>>,
}

impl Stats {
    fn push(&mut self, sample: Option<Duration>) {
        if self.samples.len() == SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    fn accuracy(&self) -> f64 {
        self.samples.iter().filter(|s| s.is_some()).count() as f64 / self.samples.len().max(1) as f64
    }

    fn median(&self) -> Option<Duration> {
        let mut echoes = [Duration::ZERO; SAMPLES];
        let mut len = 0;
        for &d in self.samples.iter().flatten() {
            echoes[len] = d;
            len += 1;
        }
        if len == 0 {
            return None;
        }
        echoes[..len].sort_unstable();
        Some(echoes[len / 2])
    }

    fn slowest(&self) -> Option<Duration> {
        self.samples.iter().flatten().max().copied()
    }
}

/// The row being typed on.
struct Row {
    line: Line,
    /// The row left of `start` when typing began: the prompt. If it changes, the shell drew
    /// another line here.
    prompt: Vec<char>,
    /// The leftmost column typed at: guesses never go left of it.
    start: usize,
    /// Where the typed text ends, as guessed.
    end: usize,
    /// Nothing is guessed on this row (a password question, wide characters, a wrapped line).
    off: bool,
}

/// What the shell should show once it has handled one more key.
struct Guess {
    /// Shown once a guess of this epoch or a later one has been confirmed.
    epoch: u64,
    at: Instant,
    /// The whole row.
    text: Vec<char>,
    cursor: usize,
    /// The columns this key changes.
    changed: Vec<usize>,
}

/// Input that couldn't be guessed was sent, with what the screen showed then: nothing is
/// guessed until that changes, since the input's effect isn't known.
struct Blocked {
    since: Instant,
    line: Line,
    col: usize,
    text: Vec<char>,
}

/// The guesses to draw over a row of the grid: these cells, dimmed, and the cursor.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Overlay {
    pub(super) line: Line,
    /// (column, character) where the guess may differ from the grid.
    pub(super) cells: Vec<(usize, char)>,
    pub(super) cursor: usize,
}

pub(super) struct Predictor {
    mode: PredictiveEcho,
    /// The title names a program excluded from guessing.
    excluded: bool,
    row: Option<Row>,
    /// The row and cursor before the first pending guess.
    base: Vec<char>,
    base_cursor: usize,
    guesses: VecDeque<Guess>,
    /// The Scrollback's length when the row was taken: when it changes, the screen scrolled.
    history: usize,
    /// The grid's columns and lines: a resize drops everything.
    size: (usize, usize),
    epoch: u64,
    /// The newest epoch the shell has echoed a guess of.
    confirmed: u64,
    blocked: Option<Blocked>,
    /// Since when the row has matched no guess.
    mismatch: Option<Instant>,
    /// Input that couldn't be guessed was sent after the pending guesses. It may take them off
    /// the screen (Enter scrolls them away), so their going isn't counted as wrong.
    overtaken: bool,
    stats: Stats,
    /// Auto has found the echo slow enough to show guesses (or Always is on).
    showing: bool,
}

impl Default for Predictor {
    fn default() -> Self {
        Self {
            mode: PredictiveEcho::Off,
            excluded: false,
            row: None,
            base: Vec::new(),
            base_cursor: 0,
            guesses: VecDeque::new(),
            history: 0,
            size: (0, 0),
            epoch: 1,
            confirmed: 0,
            blocked: None,
            mismatch: None,
            overtaken: false,
            stats: Stats::default(),
            showing: false,
        }
    }
}

/// The characters of row `line`.
fn row_text<T>(term: &Term<T>, line: Line) -> Vec<char> {
    term.grid()[line]
        .iter()
        .map(|cell| if cell.c == '\t' || cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c })
        .collect()
}

/// Whether row `line` holds the exact characters in `expected`, without allocating.
fn row_equals_chars<T>(term: &Term<T>, line: Line, expected: &[char]) -> bool {
    let cells = &term.grid()[line];
    cells.len() == expected.len()
        && cells.iter().zip(expected).all(|(cell, &want)| {
            let c = if cell.c == '\t' || cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c };
            c == want
        })
}

/// Whether typing on row `line`, started at column `x` and now at column `cursor`, can be guessed.
fn row_ok<T>(term: &Term<T>, line: Line, x: usize, cursor: usize, text: &[char]) -> bool {
    let row = &term.grid()[line];
    let cols = term.columns();
    let tricky = Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    if (0..cols).any(|col| row[Column(col)].flags.intersects(tricky)) {
        return false;
    }
    // The line goes on onto the next row: an edit would shift text across rows.
    if cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE) {
        return false;
    }
    // A pager's prompt (less, git log): a key is a command, not text.
    if x == 1 && line.0 == term.screen_lines() as i32 - 1 && text.first() == Some(&':') {
        return false;
    }
    // Up to the cursor: a question can come after something typed ahead of it on the row.
    let before: String = text[..cursor.min(text.len())].iter().collect();
    !asks_for_password(&before)
}

impl Predictor {
    pub(super) fn set_mode(&mut self, mode: PredictiveEcho) {
        if mode != self.mode {
            self.mode = mode;
            self.reset();
            self.update_showing();
        }
    }

    pub(super) fn is_on(&self) -> bool {
        self.mode != PredictiveEcho::Off
    }

    /// Nothing is waiting for the shell: output needn't be looked at. (`typed` looks before
    /// guessing anyway.)
    pub(super) fn is_idle(&self) -> bool {
        self.guesses.is_empty() && self.blocked.is_none()
    }

    /// The terminal's title changed: a program like vim takes typing its own way.
    pub(super) fn set_title(&mut self, title: &str) {
        let excluded = title
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| EXCLUDED_PROGRAMS.iter().any(|program| word.eq_ignore_ascii_case(program)));
        if excluded != self.excluded {
            self.excluded = excluded;
            self.reset();
        }
    }

    /// Forget the row and every guess (the Session reconnected, the screen was resized).
    /// What was learned about the echo time stays.
    pub(super) fn reset(&mut self) {
        self.drop_guesses();
        self.row = None;
        self.blocked = None;
    }

    fn drop_guesses(&mut self) {
        self.guesses.clear();
        self.mismatch = None;
        self.overtaken = false;
        // What is guessed next waits for its echo before it shows.
        self.epoch += 1;
    }

    fn allowed<T>(&self, term: &Term<T>) -> bool {
        let mode = *term.mode();
        self.is_on()
            && !self.excluded
            && !mode.contains(TermMode::ALT_SCREEN)
            && !mode.contains(TermMode::INSERT)
            && mode.contains(TermMode::LINE_WRAP)
    }

    fn timeout(&self) -> Duration {
        self.stats.slowest().map_or(MIN_TIMEOUT, |slowest| (slowest * 3 / 2).clamp(MIN_TIMEOUT, MAX_TIMEOUT))
    }

    fn mismatch_grace(&self) -> Duration {
        self.stats.median().map_or(MISMATCH_GRACE, |median| median.clamp(MISMATCH_GRACE, MAX_MISMATCH_GRACE))
    }

    /// Keys typed: guess what they do, before `bytes` are sent.
    pub(super) fn typed<T>(&mut self, term: &Term<T>, bytes: &[u8], now: Instant) {
        if !self.is_on() {
            return;
        }
        self.check(term, now);
        if !self.allowed(term) {
            return;
        }
        if self.blocked.is_some() || !self.take_row(term) {
            self.unpredicted(term, now);
            return;
        }
        let (keys, all) = keys(bytes);
        for key in keys {
            if !self.guess(term, key, now) {
                self.unpredicted(term, now);
                return;
            }
        }
        if !all {
            self.unpredicted(term, now);
        }
    }

    /// Input that isn't guessed is about to be sent: a key, a paste, a command typed for the
    /// user, a mouse click reported to the program.
    pub(super) fn unpredicted<T>(&mut self, term: &Term<T>, now: Instant) {
        if !self.is_on() {
            return;
        }
        self.epoch += 1;
        if !self.guesses.is_empty() {
            self.overtaken = true;
        }
        let cursor = term.grid().cursor.point;
        self.blocked = Some(Blocked { since: now, line: cursor.line, col: cursor.column.0, text: row_text(term, cursor.line) });
    }

    /// The row the cursor is on, taken for typing; whether keys can be guessed there.
    fn take_row<T>(&mut self, term: &Term<T>) -> bool {
        if !self.guesses.is_empty() {
            // `check` has made sure the cursor is still on the row.
            return self.row.as_ref().is_some_and(|row| !row.off);
        }
        let grid = term.grid();
        let cursor = grid.cursor.point;
        let x = cursor.column.0;
        let text = row_text(term, cursor.line);
        let same = self.row.as_ref().is_some_and(|row| {
            let kept = row.start.min(x);
            row.line == cursor.line && self.history == grid.history_size() && text[..kept] == row.prompt[..kept]
        });
        if same {
            // Without a key, the shell moved the cursor or wrote left of it since its last echo: a
            // question after something typed ahead, perhaps. It must echo again first.
            if x != self.base_cursor || self.base.get(..x) != Some(&text[..x]) {
                self.epoch += 1;
            }
            let row = self.row.as_mut().expect("the row");
            row.start = row.start.min(x);
            row.prompt.truncate(row.start);
            // The shell's own idea of the line: text deleted by a key that wasn't guessed
            // (Ctrl+U) is gone.
            let mut end = row.end.max(x);
            while end > x && text[end - 1] == ' ' {
                end -= 1;
            }
            row.end = end;
            row.off = !row_ok(term, cursor.line, row.start, x, &text);
        } else {
            // The first key on a line shows once the shell has echoed it.
            self.epoch += 1;
            self.history = grid.history_size();
            let off = !row_ok(term, cursor.line, x, x, &text);
            self.row = Some(Row { line: cursor.line, prompt: text[..x].to_vec(), start: x, end: x, off });
        }
        self.row.as_ref().is_some_and(|row| !row.off)
    }

    /// The columns pending guesses change.
    fn touched(&self) -> Vec<usize> {
        let mut cols: Vec<usize> = self.guesses.iter().flat_map(|g| g.changed.iter().copied()).collect();
        cols.sort_unstable();
        cols.dedup();
        cols
    }

    /// Guess what `key` does to the row; false when it can't be guessed.
    fn guess<T>(&mut self, term: &Term<T>, key: Key, now: Instant) -> bool {
        let touched = self.touched();
        let Some(row) = self.row.as_mut() else { return false };
        let real = row_text(term, row.line);
        let (mut text, mut x) = match self.guesses.back() {
            Some(last) => {
                let mut text = real.clone();
                for &col in &touched {
                    text[col] = last.text[col];
                }
                (text, last.cursor)
            }
            None => (real.clone(), term.grid().cursor.point.column.0),
        };
        let before = text.clone();
        let cols = text.len();
        let mut end = row.end;
        // Editing inside the text shifts what follows it, which must be all there is: a right
        // prompt (zsh) would move too.
        let nothing_after = text[end.min(cols)..].iter().all(|&c| c == ' ');
        match key {
            Key::Char(c) => {
                // The last column wraps in ways that differ from shell to shell.
                if end + 1 >= cols || x > end {
                    return false;
                }
                if x < end {
                    if !nothing_after {
                        return false;
                    }
                    text.copy_within(x..end, x + 1);
                }
                text[x] = c;
                end += 1;
                x += 1;
            }
            Key::Backspace => {
                if x <= row.start || x > end {
                    return false;
                }
                if x < end {
                    if !nothing_after {
                        return false;
                    }
                    text.copy_within(x..end, x - 1);
                }
                text[end - 1] = ' ';
                end -= 1;
                x -= 1;
            }
            Key::Delete => {
                if x >= end || !nothing_after {
                    return false;
                }
                text.copy_within(x + 1..end, x);
                text[end - 1] = ' ';
                end -= 1;
            }
            Key::Left => {
                if x <= row.start {
                    return false;
                }
                x -= 1;
            }
            Key::Right => {
                // At the end, fish and zsh-autosuggestions take the suggestion.
                if x >= end {
                    return false;
                }
                x += 1;
            }
            Key::WordLeft | Key::WordRight => {
                let target = word_target(&text, x, key == Key::WordRight);
                if target == x {
                    // Nothing to move over: the shell does nothing either.
                    return true;
                }
                if target < row.start || target > end {
                    return false;
                }
                x = target;
            }
        }
        row.end = end;
        let changed = (0..cols).filter(|&col| text[col] != before[col]).collect();
        if self.guesses.is_empty() {
            self.base = real;
            self.base_cursor = term.grid().cursor.point.column.0;
        }
        self.guesses.push_back(Guess { epoch: self.epoch, at: now, text, cursor: x, changed });
        true
    }

    /// Compare the screen with the guesses: output arrived, or a deadline passed.
    pub(super) fn check<T>(&mut self, term: &Term<T>, now: Instant) {
        if !self.is_on() {
            return;
        }
        let size = (term.columns(), term.screen_lines());
        if size != self.size || !self.allowed(term) {
            self.size = size;
            if self.row.is_some() || self.blocked.is_some() {
                self.reset();
            }
            self.update_showing();
            return;
        }
        let timeout = self.timeout();
        if let Some(blocked) = &self.blocked {
            let cursor = term.grid().cursor.point;
            let changed = cursor.line != blocked.line
                || cursor.column.0 != blocked.col
                || !row_equals_chars(term, blocked.line, &blocked.text);
            if (changed && self.guesses.is_empty()) || now.duration_since(blocked.since) >= timeout {
                self.blocked = None;
            }
        }
        if self.guesses.is_empty() {
            return;
        }
        let Some(row) = &self.row else {
            self.drop_guesses();
            return;
        };
        let grid = term.grid();
        let cursor = grid.cursor.point;
        // The shell went on to another line (a command ran, the screen scrolled or cleared).
        if cursor.line != row.line || grid.history_size() != self.history {
            self.drop_guesses();
            self.update_showing();
            return;
        }
        let real = row_text(term, row.line);
        if real[..row.start] != row.prompt[..] {
            self.drop_guesses();
            self.update_showing();
            return;
        }
        let touched = self.touched();
        let x = cursor.column.0;
        // Blank in a guess after its cursor matches anything: fish redraws a suggestion there.
        let fits = |text: &[char], at: usize| {
            at == x && touched.iter().all(|&col| real[col] == text[col] || (text[col] == ' ' && col >= at))
        };
        let caught_up = (1..=self.guesses.len())
            .rev()
            .find(|&n| fits(&self.guesses[n - 1].text, self.guesses[n - 1].cursor))
            .or_else(|| fits(&self.base, self.base_cursor).then_some(0));
        // A row that still looks as it did before the guesses doesn't show the shell got to them.
        let echoed = !fits(&self.base, self.base_cursor);
        match caught_up {
            Some(0) => self.mismatch = None,
            Some(n) => {
                self.mismatch = None;
                let last = &self.guesses[n - 1];
                self.base = last.text.clone();
                self.base_cursor = last.cursor;
                for guess in self.guesses.drain(..n) {
                    if echoed {
                        self.stats.push(Some(now.duration_since(guess.at)));
                        self.confirmed = self.confirmed.max(guess.epoch);
                    }
                }
                if self.guesses.is_empty() {
                    self.overtaken = false;
                }
            }
            None => {
                let since = *self.mismatch.get_or_insert(now);
                if now.duration_since(since) >= self.mismatch_grace() {
                    if !self.overtaken {
                        self.stats.push(None);
                    }
                    self.drop_guesses();
                }
            }
        }
        if self.guesses.front().is_some_and(|g| now.duration_since(g.at) >= timeout) {
            self.drop_guesses();
        }
        self.update_showing();
    }

    fn update_showing(&mut self) {
        self.showing = match self.mode {
            PredictiveEcho::Off => false,
            PredictiveEcho::Always => true,
            PredictiveEcho::Auto if self.stats.samples.len() < MIN_SAMPLES => self.showing,
            PredictiveEcho::Auto if self.stats.accuracy() <= MIN_ACCURACY => false,
            PredictiveEcho::Auto => match self.stats.median() {
                Some(echo) if echo >= SHOW_AT => true,
                Some(echo) if echo < HIDE_BELOW => false,
                _ => self.showing,
            },
        };
    }

    /// When `check` should run next even if no output comes: a guess or a block times out, or
    /// a mismatch has lasted its grace.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let timeout = self.timeout();
        let grace = self.mismatch_grace();
        [
            self.guesses.front().map(|g| g.at + timeout),
            self.blocked.as_ref().map(|b| b.since + timeout),
            self.mismatch.map(|since| since + grace),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// The guesses to draw, if any show.
    pub(super) fn overlay(&self) -> Option<Overlay> {
        if !self.showing || self.mismatch.is_some() {
            return None;
        }
        let row = self.row.as_ref()?;
        let shown = self.guesses.iter().take_while(|g| g.epoch <= self.confirmed).count();
        let last = self.guesses.get(shown.checked_sub(1)?)?;
        let mut cells: Vec<(usize, char)> = self
            .guesses
            .iter()
            .take(shown)
            .flat_map(|g| g.changed.iter().map(|&col| (col, last.text[col])))
            .collect();
        cells.sort_unstable_by_key(|&(col, _)| col);
        cells.dedup_by_key(|(col, _)| *col);
        Some(Overlay { line: row.line, cells, cursor: last.cursor })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    /// A terminal, the shell's output fed in by hand, and a clock.
    struct Shell {
        term: Term<VoidListener>,
        parser: Processor,
        p: Predictor,
        now: Instant,
    }

    impl Shell {
        fn new(mode: PredictiveEcho) -> Self {
            let term = Term::new(Config::default(), &TermSize::new(40, 5), VoidListener);
            let mut p = Predictor::default();
            p.set_mode(mode);
            let mut shell = Self { term, parser: Processor::new(), p, now: Instant::now() };
            shell.output("$ ");
            shell
        }

        /// The server prints `text`.
        fn output(&mut self, text: &str) {
            self.parser.advance(&mut self.term, text.as_bytes());
            self.p.check(&self.term, self.now);
        }

        fn typed(&mut self, bytes: &str) {
            self.p.typed(&self.term, bytes.as_bytes(), self.now);
        }

        fn later(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
            self.p.check(&self.term, self.now);
        }

        /// The cursor's row as drawn, guesses included, trimmed, with `|` at the cursor.
        fn shown(&self) -> String {
            let cursor = self.term.grid().cursor.point;
            let mut text = row_text(&self.term, cursor.line);
            let mut at = cursor.column.0;
            if let Some(overlay) = self.p.overlay() {
                assert_eq!(overlay.line, cursor.line);
                for (col, c) in overlay.cells {
                    text[col] = c;
                }
                at = overlay.cursor;
            }
            text.insert(at, '|');
            text.into_iter().collect::<String>().trim_end().to_string()
        }

        /// Type `keys` one at a time, each echoed `ms` later, so Auto learns the echo time.
        fn warm_up(&mut self, keys: &str, ms: u64) {
            for c in keys.chars() {
                self.typed(&c.to_string());
                self.later(ms);
                self.output(&c.to_string());
            }
        }
    }

    #[test]
    fn keys_are_read_up_to_the_first_that_cant_be_guessed() {
        assert_eq!(keys(b"ab"), (vec![Key::Char('a'), Key::Char('b')], true));
        assert_eq!(keys("é".as_bytes()), (vec![Key::Char('é')], true));
        assert_eq!(keys(b"\x7f\x1b[D\x1bOC\x1b[3~"), (vec![Key::Backspace, Key::Left, Key::Right, Key::Delete], true));
        assert_eq!(keys(b"\x1b[1;5D\x1bf"), (vec![Key::WordLeft, Key::WordRight], true));
        assert_eq!(keys(b"a\r"), (vec![Key::Char('a')], false));
        assert_eq!(keys(b"\t"), (vec![], false));
        assert_eq!(keys(b"\x1b[A"), (vec![], false));
        assert_eq!(keys(b"\x1b\x7f"), (vec![], false));
        assert_eq!(keys("界".as_bytes()), (vec![], false));
    }

    #[test]
    fn word_moves_go_as_readline_does() {
        let text: Vec<char> = "$ git commit -m".chars().collect();
        assert_eq!(word_target(&text, 15, false), 14);
        assert_eq!(word_target(&text, 14, false), 6);
        assert_eq!(word_target(&text, 6, false), 2);
        assert_eq!(word_target(&text, 2, true), 5);
        assert_eq!(word_target(&text, 5, true), 12);
    }

    #[test]
    fn always_shows_typing_once_the_first_key_on_the_line_was_echoed() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.typed("l");
        assert_eq!(s.shown(), "$ |", "the first key on a line waits for its echo");
        s.typed("s");
        s.later(80);
        s.output("l");
        assert_eq!(s.shown(), "$ ls|", "after the first echo the rest shows");
        s.typed(" -la");
        assert_eq!(s.shown(), "$ ls -la|");
        s.output("s -l");
        assert_eq!(s.shown(), "$ ls -la|");
        s.output("a");
        assert_eq!(s.shown(), "$ ls -la|");
        assert!(s.p.guesses.is_empty(), "all confirmed");
    }

    #[test]
    fn auto_shows_guesses_only_while_the_echo_is_slow() {
        let mut s = Shell::new(PredictiveEcho::Auto);
        s.warm_up("echo", 5);
        s.typed(" ");
        assert_eq!(s.shown(), "$ echo|", "a fast echo needs no guesses");
        s.output(" ");
        s.warm_up("hello", 120);
        s.typed("!");
        assert_eq!(s.shown(), "$ echo hello!|");
    }

    #[test]
    fn backspace_and_edits_inside_the_line_shift_the_rest() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("cat fil", 50);
        s.typed("\x1b[D\x1b[D");
        assert_eq!(s.shown(), "$ cat f|il");
        s.typed("X");
        assert_eq!(s.shown(), "$ cat fX|il");
        s.typed("\x7f");
        assert_eq!(s.shown(), "$ cat f|il");
        s.typed("\x1b[3~");
        assert_eq!(s.shown(), "$ cat f|l");
        // bash: back two, insert and redraw the rest, back again, and so on.
        s.output("\x08\x08");
        s.output("Xil\x08\x08");
        s.output("\x08il \x08\x08\x08");
        s.output("l \x08\x08");
        assert!(s.p.guesses.is_empty());
        assert_eq!(s.shown(), "$ cat f|l");
    }

    #[test]
    fn bash_confirms_every_guess() {
        // Each key and what bash 5 (readline, no inputrc) wrote back for it, recorded on a pty.
        let recorded: [(&str, &str); 17] = [
            ("e", "e"),
            ("c", "c"),
            ("h", "h"),
            ("o", "o"),
            (" ", " "),
            ("a", "a"),
            ("b", "b"),
            ("c", "c"),
            ("\x1b[D", "\x08"),
            ("\x1b[D", "\x08"),
            ("X", "Xbc\x08\x08"),
            ("\x7f", "\x08\x1b[1Pbc\x08\x08"),
            ("\x1b[3~", "\x1b[1Pc\x08"),
            ("\x1b[1;5D", "\x08"),
            ("\x1b[1;5C", "\x1b[C\x1b[C"),
            ("\x1bb", "\x08\x08"),
            ("\x1bf", "\x1b[C\x1b[C"),
        ];
        let mut s = Shell::new(PredictiveEcho::Always);
        s.output("\x1b[?2004h");
        for (key, echo) in recorded {
            s.typed(key);
            s.later(40);
            s.output(echo);
            assert!(s.p.guesses.is_empty() && s.p.blocked.is_none(), "after {key:?}");
        }
        assert_eq!(s.p.stats.samples.len(), recorded.len());
        assert!(s.p.stats.samples.iter().all(Option::is_some), "no guess was wrong");
        assert_eq!(s.shown(), "$ echo ac|");
        // Typed ahead of the echoes, all at once: shown at once, and confirmed as they come.
        s.typed("\x1b[D\x1b[DZ");
        assert_eq!(s.shown(), "$ echo Z|ac");
        s.output("\x08\x08");
        s.output("Zac\x08\x08");
        assert!(s.p.guesses.is_empty());
        assert!(s.p.stats.samples.iter().all(Option::is_some));
    }

    #[test]
    fn nothing_typed_at_a_password_question_shows() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("sudo", 50);
        s.typed("\r");
        s.output("\r\n[sudo] password for ana: ");
        s.typed("secret");
        assert_eq!(s.shown(), "[sudo] password for ana: |");
        s.later(600);
        assert_eq!(s.shown(), "[sudo] password for ana: |");
    }

    /// Typed ahead while a command was starting, a key is echoed at the start of the row its
    /// password question then goes on. The question looked like typing already echoed, so the
    /// password showed.
    #[test]
    fn nothing_typed_at_a_question_after_typing_ahead_shows() {
        for question in ["ana@web01's password: ", "PIN? "] {
            let mut s = Shell::new(PredictiveEcho::Always);
            s.warm_up("ssh web01", 50);
            s.typed("\r");
            s.output("\r\n");
            s.warm_up("y", 50);
            s.output(question);
            for key in ["s", "e", "c", "\x7f", "r"] {
                s.typed(key);
                assert_eq!(s.shown(), format!("y{}|", question), "after {key:?}");
                s.later(20);
            }
        }
    }

    #[test]
    fn a_key_that_echoes_nothing_keeps_its_guesses_hidden() {
        // Not recognized as a password question, and still nothing shows: the first key on a
        // line waits for its echo, which never comes.
        let mut s = Shell::new(PredictiveEcho::Always);
        s.output("\r\nPIN? ");
        s.typed("1234");
        assert_eq!(s.shown(), "PIN? |");
        s.later(600);
        assert!(s.p.guesses.is_empty(), "timed out");
        assert!(s.p.stats.samples.is_empty(), "a timeout is no wrong guess");
    }

    #[test]
    fn a_wrong_guess_goes_and_counts() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("ab", 50);
        s.typed("c");
        assert_eq!(s.shown(), "$ abc|");
        s.output("C");
        assert_eq!(s.shown(), "$ abC|", "hidden at once");
        s.later(200);
        assert!(s.p.guesses.is_empty());
        assert_eq!(s.p.stats.samples.back(), Some(&None));
    }

    #[test]
    fn after_a_key_that_cant_be_guessed_nothing_is_guessed_until_the_screen_changes() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("git ch", 50);
        s.typed("\t");
        s.typed("x");
        assert_eq!(s.shown(), "$ git ch|", "the completion isn't known yet");
        s.output("eckout ");
        s.output("x");
        s.typed("y");
        assert_eq!(s.shown(), "$ git checkout x|", "the first key after it waits for its echo");
        s.output("y");
        s.typed("z");
        assert_eq!(s.shown(), "$ git checkout xyz|");
    }

    #[test]
    fn enter_moving_to_the_next_line_isnt_a_wrong_guess() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("l", 50);
        s.typed("s");
        s.typed("\r");
        s.output("s\r\nfile\r\n$ ");
        assert!(s.p.guesses.is_empty());
        assert!(s.p.stats.samples.iter().all(Option::is_some));
        assert_eq!(s.shown(), "$ |");
    }

    #[test]
    fn nothing_is_guessed_left_of_where_typing_started() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("a", 50);
        s.typed("\x7f");
        assert_eq!(s.shown(), "$ |");
        s.typed("\x7f");
        assert_eq!(s.shown(), "$ |", "not into the prompt");
        s.typed("b");
        assert_eq!(s.shown(), "$ |", "the key after one that wasn't guessed waits");
    }

    #[test]
    fn a_suggestion_after_the_cursor_is_left_to_the_shell() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("g", 50);
        // fish suggests the rest in grey.
        s.output("\x1b[90mit status\x1b[0m\x1b[9D");
        s.typed("i");
        assert_eq!(s.shown(), "$ gi|t status");
        s.typed("\x1b[C");
        assert_eq!(s.shown(), "$ gi|t status", "Right at the end takes the suggestion: the shell's to draw");
        assert!(s.p.blocked.is_some());
    }

    #[test]
    fn full_screen_programs_and_excluded_titles_get_no_guesses() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("vi", 50);
        s.output("\x1b[?1049h");
        s.typed("i");
        assert!(s.p.guesses.is_empty());
        s.output("\x1b[?1049l");
        s.p.set_title("vim notes.txt");
        s.typed("i");
        assert!(s.p.guesses.is_empty());
        s.p.set_title("ana@web01: ~");
        s.typed("i");
        assert_eq!(s.p.guesses.len(), 1);
    }

    #[test]
    fn off_guesses_nothing() {
        let mut s = Shell::new(PredictiveEcho::Off);
        s.warm_up("abc", 100);
        s.typed("d");
        assert!(s.p.guesses.is_empty());
        assert!(s.p.overlay().is_none());
    }

    #[test]
    fn a_network_blip_caps_the_prediction_timeout() {
        let mut s = Shell::new(PredictiveEcho::Always);
        // Simulate a 10 s spotty-link blip whose echo arrived before the timeout check ran.
        s.typed("a");
        s.now += Duration::from_secs(10);
        s.output("a");
        assert_eq!(s.p.timeout(), MAX_TIMEOUT);
        // An unpredicted key that leaves the screen unchanged (e.g. Tab with no match) unblocks
        // at MAX_TIMEOUT instead of staying wedged for 15 s.
        s.typed("\t");
        assert!(s.p.blocked.is_some());
        s.later(MAX_TIMEOUT.as_millis() as u64);
        assert!(s.p.blocked.is_none());
    }

    #[test]
    fn high_rtt_split_redraws_are_not_counted_as_wrong_guesses() {
        let mut s = Shell::new(PredictiveEcho::Always);
        s.warm_up("cat ab", 300);
        s.typed("\x1b[D");
        s.later(300);
        s.output("\x08");
        // Insert 'X' before 'b': bash redraws in two packets 220 ms apart on a 300 ms link.
        s.typed("X");
        assert_eq!(s.shown(), "$ cat aX|b");
        s.later(100);
        s.output("Xb"); // First half: cursor hasn't moved back yet -> mismatch.
        assert_eq!(s.shown(), "$ cat aXb|", "hidden during the split redraw");
        s.later(220); // Longer than the old 150 ms grace, within the 300 ms scaled grace.
        s.output("\x08");
        assert!(s.p.guesses.is_empty());
        assert!(s.p.stats.samples.iter().all(Option::is_some), "split redraw must not count as wrong");
        assert_eq!(s.shown(), "$ cat aX|b");
    }
}
