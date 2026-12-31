//! Scrollback search: finding text in a Session's output, its Scrollback included.
//!
//! The grid's text is copied into a [`Snapshot`] and the pattern runs over the copy, off the UI
//! thread: the terminal is locked only while rows are copied, never while a pattern runs, so
//! searching 500,000 lines holds up neither output nor typing. The copy is kept while the search
//! is open, and as output arrives only rows that can have changed are copied again ([`refresh`]):
//! a row in the Scrollback never changes; it only moves up and, once the Scrollback is full,
//! drops off the top.
//!
//! Each row of the grid is one line of the copy, except that a row which wraps runs on into the
//! next with nothing in between, so a match can span a wrapped line. Before a match is shown, the
//! row it is on is checked against the copy, so a highlight is only ever drawn over the text it
//! matched, even when output has moved the rows since the copy was made.
//!
//! As output arrives the matches are found again the same way: those in the rows kept from the
//! last copy stay, and only the new rows are searched ([`Matches::refind`]).
//!
//! [`refresh`]: Snapshot::refresh

use std::ops::Range;

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags, LineLength};
use alacritty_terminal::term::{Term, TermMode};
use regex::{Regex, RegexBuilder};

/// Most matches kept, the newest ones; all are counted.
pub const MAX_MATCHES: usize = 100_000;
/// Rows of the copy compared with the grid to find out how far the rows have moved.
const SAMPLES: usize = 8;

/// What to look for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case_sensitive: bool,
    pub regex: bool,
}

impl Query {
    /// The pattern to run: `None` for an empty query, an error for a regular expression that
    /// doesn't parse (its message's first line).
    pub fn compile(&self) -> Result<Option<Regex>, String> {
        if self.text.is_empty() {
            return Ok(None);
        }
        let pattern = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            // Rows are joined with line breaks: `^` and `$` mean a line's start and end.
            .multi_line(true)
            .build()
            .map(Some)
            .map_err(|err| match err {
                regex::Error::Syntax(text) => {
                    let reason = text.lines().last().unwrap_or_default().trim();
                    reason.strip_prefix("error: ").unwrap_or(reason).to_string()
                }
                regex::Error::CompiledTooBig(_) => "Pattern is too large".to_string(),
                _ => "Invalid pattern".to_string(),
            })
    }
}

/// Matches as byte ranges of a [`Snapshot`]'s text, oldest first.
#[derive(Debug, Clone, Default)]
pub struct Matches {
    /// The newest [`MAX_MATCHES`] matches.
    pub ranges: Vec<Range<usize>>,
    /// The row of the copy each match starts on, for the minimap.
    pub starts: Vec<usize>,
    /// All matches, including the older ones not kept.
    pub total: usize,
}

impl Matches {
    /// Run `regex` over the copy. Empty matches (`a*` between letters) are not shown.
    pub fn find(snapshot: &Snapshot, regex: &Regex) -> Self {
        Self::find_keeping(snapshot, regex, MAX_MATCHES)
    }

    fn find_keeping(snapshot: &Snapshot, regex: &Regex, keep: usize) -> Self {
        let mut found = Found::new(snapshot, 0, keep);
        for m in regex.find_iter(&snapshot.text) {
            if !m.is_empty() {
                found.push(m.range());
            }
        }
        found.finish()
    }

    /// The matches of `regex` in `new`, which [`Snapshot::assemble`] built from `old`, given
    /// that `self` are its matches in `old`: what [`Matches::find`] gives, but as output streams
    /// in, only the new rows are searched.
    ///
    /// A pattern runs within a line when it can't match a line break, so the rows kept from
    /// `old` keep their matches, but for the first line (the text above it dropped off the
    /// top, which `\A` and a wrapped row's `^` and `\b` can tell) and the last one (it may
    /// run on into the new rows). A pattern that can match a line break is run over all of
    /// `new` again, as is `new` when it was copied afresh.
    pub fn refind(&self, old: &Snapshot, new: &Snapshot, refreshed: Refreshed, regex: &Regex) -> Self {
        self.refind_keeping(old, new, refreshed, regex, MAX_MATCHES)
    }

    fn refind_keeping(&self, old: &Snapshot, new: &Snapshot, refreshed: Refreshed, regex: &Regex, keep: usize) -> Self {
        if std::ptr::eq(old, new) {
            return self.clone();
        }
        self.follow(old, new, refreshed, regex, keep).unwrap_or_else(|| Self::find_keeping(new, regex, keep))
    }

    /// [`Self::refind`] without searching all of `new`, or `None` when that is needed.
    fn follow(&self, old: &Snapshot, new: &Snapshot, refreshed: Refreshed, regex: &Regex, keep: usize) -> Option<Self> {
        let Refreshed::Moved(moved) = refreshed else { return None };
        let kept = new.kept;
        if kept == 0 || crosses_lines(regex) {
            return None;
        }
        // `new` starts with `kept` bytes of `old`, from its row `moved` on.
        let dropped = old.rows.get(moved)?.start;
        let edge = kept.min(64);
        if old.text.len() < dropped + kept
            || old.text.as_bytes()[dropped..dropped + edge] != new.text.as_bytes()[..edge]
            || old.text.as_bytes()[dropped + kept - edge..dropped + kept] != new.text.as_bytes()[kept - edge..kept]
        {
            return None;
        }
        // Lines searched again: the first, unless nothing dropped off the top, and everything
        // from the start of the last kept line on. The lines between keep their matches.
        let head = if dropped == 0 { 0 } else { new.text.find('\n')? + 1 };
        let resume = new.text[..kept].rfind('\n').map_or(0, |i| i + 1);
        if head > resume {
            return None;
        }
        let (old_head, old_resume) = (dropped + head, dropped + resume);
        // When the matches counted include some not kept, count those around them again: the
        // text dropped off the top, or the old screen.
        let count = |text: &str, at: usize| {
            let mut count = 0;
            scan(text, at, regex, |_| count += 1);
            count
        };
        let before_resume =
            self.counted_before(old_resume).unwrap_or_else(|| self.total - count(&old.text, old_resume));
        let before_head = self.counted_before(old_head).unwrap_or_else(|| count(&old.text[..old_head], 0));
        let (lo, hi) = (
            self.ranges.partition_point(|m| m.start < old_head),
            self.ranges.partition_point(|m| m.start < old_resume),
        );
        let middle = before_resume - before_head;
        // Matches between the first line and the last kept one that weren't kept.
        let unkept = middle - (hi - lo);

        let mut first = Found::new(new, 0, keep);
        scan(&new.text[..head], 0, regex, |m| first.push(m));
        let mut last = Found::new(new, new.position(resume).0, keep);
        scan(&new.text, resume, regex, |m| last.push(m));
        let (first, last) = (first.finish(), last.finish());
        if unkept > 0 && hi - lo + last.ranges.len() < keep {
            // The matches to keep include some the old search didn't.
            return None;
        }

        let mut ranges = Vec::with_capacity(keep.min(first.ranges.len() + (hi - lo) + last.ranges.len()));
        let mut starts = Vec::with_capacity(ranges.capacity());
        // How many of `len` matches followed by `after` more are too old to keep.
        let skip = |len: usize, after: usize| len.saturating_sub(keep.saturating_sub(after));
        let after_first = (hi - lo) + last.ranges.len();
        if unkept == 0 {
            let from = skip(first.ranges.len(), after_first);
            ranges.extend_from_slice(&first.ranges[from..]);
            starts.extend_from_slice(&first.starts[from..]);
        }
        let from = lo + skip(hi - lo, last.ranges.len());
        ranges.extend(self.ranges[from..hi].iter().map(|m| m.start - dropped..m.end - dropped));
        starts.extend(self.starts[from..hi].iter().map(|row| row - moved));
        let from = skip(last.ranges.len(), 0);
        ranges.extend_from_slice(&last.ranges[from..]);
        starts.extend_from_slice(&last.starts[from..]);
        Some(Self { ranges, starts, total: first.total + middle + last.total })
    }

    /// How many matches start before byte `at`, or `None` when that includes some not kept.
    fn counted_before(&self, at: usize) -> Option<usize> {
        let unkept = self.total - self.ranges.len();
        if unkept > 0 && self.ranges.first().is_none_or(|m| m.start > at) {
            return None;
        }
        Some(self.total - (self.ranges.len() - self.ranges.partition_point(|m| m.start < at)))
    }

    /// The position shown to the user of the match at `index` (1 is the oldest counted).
    pub fn ordinal(&self, index: usize) -> usize {
        self.total - self.ranges.len() + index + 1
    }

    /// The match to show for `anchor` (a byte of the copy): the last match that starts at or
    /// before it, so searching goes up from where you are, as the Scrollback is read from the
    /// bottom. Without one above, the newest.
    pub fn at_or_before(&self, anchor: usize) -> Option<usize> {
        let after = self.ranges.partition_point(|m| m.start <= anchor);
        after.checked_sub(1).or_else(|| self.ranges.len().checked_sub(1))
    }
}

/// Matches as they are found, oldest first, keeping the newest `keep` and counting them all.
struct Found<'a> {
    snapshot: &'a Snapshot,
    /// The row of the last match, from which the next one's is looked for.
    row: usize,
    keep: usize,
    matches: Matches,
}

impl<'a> Found<'a> {
    fn new(snapshot: &'a Snapshot, row: usize, keep: usize) -> Self {
        Self { snapshot, row, keep, matches: Matches::default() }
    }

    fn push(&mut self, m: Range<usize>) {
        let Matches { ranges, starts, total } = &mut self.matches;
        *total += 1;
        // Matches come in order, so the row only moves forward.
        while self.snapshot.rows.get(self.row + 1).is_some_and(|r| r.start <= m.start) {
            self.row += 1;
        }
        ranges.push(m);
        starts.push(self.row);
        // Drop the oldest in batches rather than one per match.
        if ranges.len() == 2 * self.keep {
            ranges.drain(..self.keep);
            starts.drain(..self.keep);
        }
    }

    fn finish(mut self) -> Matches {
        let Matches { ranges, starts, .. } = &mut self.matches;
        if ranges.len() > self.keep {
            let excess = ranges.len() - self.keep;
            ranges.drain(..excess);
            starts.drain(..excess);
        }
        self.matches
    }
}

/// Run `regex` over `text` from byte `at` on, calling `each` with every match that isn't empty,
/// in the same places [`Regex::find_iter`] finds them: the text before `at` is seen by `^` and
/// `\b`, and an empty match passes over the character after it.
fn scan(text: &str, mut at: usize, regex: &Regex, mut each: impl FnMut(Range<usize>)) {
    while at <= text.len() {
        let Some(m) = regex.find_at(text, at) else { return };
        if m.is_empty() {
            at = m.end() + text[m.end()..].chars().next().map_or(1, char::len_utf8);
        } else {
            each(m.range());
            at = m.end();
        }
    }
}

/// Whether a match of `regex` can take in a line break, and so run from one row of the copy
/// into the next one that doesn't wrap. When it can't, each line is searched on its own.
pub fn crosses_lines(regex: &Regex) -> bool {
    use regex_syntax::hir::{Class, Hir, HirKind};
    fn can(hir: &Hir) -> bool {
        match hir.kind() {
            HirKind::Empty | HirKind::Look(_) => false,
            HirKind::Literal(literal) => literal.0.contains(&b'\n'),
            HirKind::Class(Class::Unicode(class)) => class.ranges().iter().any(|r| r.start() <= '\n' && '\n' <= r.end()),
            HirKind::Class(Class::Bytes(class)) => class.ranges().iter().any(|r| r.start() <= b'\n' && b'\n' <= r.end()),
            HirKind::Repetition(repetition) => repetition.max != Some(0) && can(&repetition.sub),
            HirKind::Capture(capture) => can(&capture.sub),
            HirKind::Concat(all) | HirKind::Alternation(all) => all.iter().any(can),
        }
    }
    // A pattern that doesn't parse here can't be told apart: take it as one that can.
    match regex_syntax::ParserBuilder::new().multi_line(true).build().parse(regex.as_str()) {
        Ok(hir) => can(&hir),
        Err(_) => true,
    }
}

/// The grid's text, copied (see the module documentation).
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    text: String,
    /// Each row's text in `text`, from the top of the Scrollback down. After a row's text comes
    /// a line break, unless the row wraps.
    rows: Vec<Range<usize>>,
    /// How many of the rows were in the Scrollback when copied.
    history: usize,
    /// The width when copied: a new width rewraps every row.
    columns: usize,
    /// Copied from the alternate screen (vim, less), a grid of its own with no Scrollback.
    alt_screen: bool,
    /// How many bytes at the start of `text` [`Snapshot::assemble`] kept from the copy before.
    kept: usize,
}

/// What [`Snapshot::refresh`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refreshed {
    /// The rows moved up by this many: row `i` of the old copy is row `i - n` of the new one,
    /// and the old rows above `n` dropped off the top.
    Moved(usize),
    /// Copied afresh: the old copy's rows have no counterpart in the new one.
    Anew,
}

impl Snapshot {
    /// Copy the whole grid, Scrollback included.
    pub fn copy<T>(term: &Term<T>) -> Self {
        let grid = term.grid();
        let mut snapshot = Self {
            history: grid.history_size(),
            columns: grid.columns(),
            alt_screen: term.mode().contains(TermMode::ALT_SCREEN),
            ..Self::default()
        };
        snapshot.push_rows(term, grid.topmost_line(), grid.bottommost_line());
        snapshot
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    fn push_rows<T>(&mut self, term: &Term<T>, from: Line, to: Line) {
        let grid = term.grid();
        let count = (to.0 - from.0 + 1).max(0) as usize;
        self.rows.reserve(count);
        self.text.reserve(count.saturating_mul(grid.columns().min(64)));
        let mut line = from;
        // The cells of lines the terminal keeps as bytes are made here, not kept in the grid.
        let mut scratch = Row::default();
        while line <= to {
            let start = self.text.len();
            // Straight from those bytes where they hold no tabs, which is several times faster.
            let wraps = match term.append_raw_text(line, &mut self.text) {
                Some(wraps) => {
                    if !wraps {
                        // As `push_row` does, leave out the blanks at the end.
                        self.text.truncate(start + self.text[start..].trim_end_matches(' ').len());
                    }
                    wraps
                }
                None => push_row(grid.read_row(line, &mut scratch), &mut self.text),
            };
            self.rows.push(start..self.text.len());
            if !wraps {
                self.text.push('\n');
            }
            line += 1;
        }
    }

    /// Bring the copy up to date with `term`, copying only the rows that can have changed:
    /// what was the screen when the copy was made, and the output since. `max_history` is the
    /// Session's Scrollback limit: until the Scrollback is full, no row drops off the top.
    ///
    /// The terminal is locked meanwhile, so this only copies rows; [`Snapshot::assemble`]
    /// builds the new copy from them without the lock.
    pub fn refresh<T>(&self, term: &Term<T>, max_history: usize) -> Fresh {
        let grid = term.grid();
        let same_grid = !self.rows.is_empty()
            && self.columns == grid.columns()
            && self.alt_screen == term.mode().contains(TermMode::ALT_SCREEN);
        let moved = if same_grid { self.shift(term, max_history) } else { None };
        // Rows still in the Scrollback that were there before are kept; the rest is copied.
        let keep = match moved {
            Some(n) if n < self.history && self.history - n <= grid.history_size() => n..self.history,
            _ => 0..0,
        };
        let first = if keep.is_empty() {
            grid.topmost_line()
        } else {
            Line((keep.end - keep.start) as i32 - grid.history_size() as i32)
        };
        let mut tail = Self {
            history: grid.history_size(),
            columns: grid.columns(),
            alt_screen: term.mode().contains(TermMode::ALT_SCREEN),
            ..Self::default()
        };
        tail.push_rows(term, first, grid.bottommost_line());
        let refreshed = match moved {
            Some(n) if !keep.is_empty() => Refreshed::Moved(n),
            // Nothing in the Scrollback to keep, yet the screen's rows are where they were.
            Some(0) if self.history == 0 && same_grid => Refreshed::Moved(0),
            _ => Refreshed::Anew,
        };
        Fresh { keep, tail, refreshed }
    }

    /// The new copy: the rows kept from this one, then the rows `refresh` copied.
    pub fn assemble(&self, fresh: Fresh) -> (Self, Refreshed) {
        let Fresh { keep, mut tail, refreshed } = fresh;
        if keep.is_empty() {
            return (tail, refreshed);
        }
        let (start, end) = (self.rows[keep.start].start, self.rows[keep.end].start);
        let mut text = String::with_capacity(end - start + tail.text.len());
        text.push_str(&self.text[start..end]);
        let mut rows: Vec<Range<usize>> = Vec::with_capacity(keep.len() + tail.rows.len());
        rows.extend(self.rows[keep].iter().map(|r| r.start - start..r.end - start));
        let base = text.len();
        text.push_str(&tail.text);
        rows.extend(tail.rows.iter().map(|r| r.start + base..r.end + base));
        tail.text = text;
        tail.rows = rows;
        tail.kept = base;
        (tail, refreshed)
    }

    /// How many rows the grid has moved up since the copy was made: rows that dropped off the
    /// top of a full Scrollback. `None` when the copy's rows can't be found in the grid (it was
    /// cleared, resized or rewrapped).
    ///
    /// Rows found in the Scrollback where the copy expects them confirm a guess; most guesses
    /// fail at the first character compared, so trying every distance stays cheap.
    pub fn shift<T>(&self, term: &Term<T>, max_history: usize) -> Option<usize> {
        let grid = term.grid();
        if self.columns != grid.columns() || self.alt_screen != term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let history = grid.history_size();
        if self.history == 0 {
            return Some(0);
        }
        // Rows only drop off the top of a full Scrollback.
        let least = self.history.saturating_sub(history);
        let most = if history >= max_history { self.history } else { 0 };
        if least > most {
            return None;
        }
        // Fast-reject wrong distances with single-cell checks on the newest Scrollback rows
        // before running the multi-row sample check. Keep scanning after the first match: if
        // another distance also passes the sample check (repeated output in a full Scrollback),
        // only keep the match if every kept row matches the grid verbatim; otherwise return
        // `None` so `refresh` copies afresh rather than keeping stale rows.
        let newest_row = self.history - 1;
        let first_char = self.row_text(newest_row).chars().next().unwrap_or(' ');
        // A second distinct leading character (one row older) rejects many repeated prefixes
        // without decoding raw lines into cells.
        let second = (self.history >= 2).then(|| {
            let c = self.row_text(newest_row - 1).chars().next().unwrap_or(' ');
            (newest_row - 1, c)
        });
        let mut scratch = Row::default();
        let mut found = None;
        for moved in least..most {
            if let Some(c) = term.first_char(Line(newest_row as i32 - moved as i32 - history as i32))
                && shown(c) != first_char
            {
                continue;
            }
            if let Some((row, expected)) = second
                && row >= moved
                && let Some(c) = term.first_char(Line(row as i32 - moved as i32 - history as i32))
                && shown(c) != expected
            {
                continue;
            }
            if self.history_matches_with(term, moved, &mut scratch) {
                if let Some(first) = found {
                    return self.history_matches_all(term, first).then_some(first);
                }
                found = Some(moved);
            }
        }
        if found.is_some() {
            return found;
        }
        self.history_matches_with(term, most, &mut scratch).then_some(most)
    }

    /// Like [`Self::shift`], for display overlays (`search_view` / `reveal_search_match`) that
    /// verify every painted row with [`row_equals`]. Checks a small window starting at `hint`
    /// first so live output on a full 100k-line Scrollback avoids scanning all 100k rows on
    /// every UI frame; falls back to [`Self::shift`] if zero or multiple candidates match.
    pub fn shift_near<T>(&self, term: &Term<T>, max_history: usize, hint: usize) -> Option<usize> {
        const WINDOW: usize = 256;
        let grid = term.grid();
        if self.columns != grid.columns() || self.alt_screen != term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let history = grid.history_size();
        if self.history == 0 {
            return Some(0);
        }
        let least = self.history.saturating_sub(history);
        let most = if history >= max_history { self.history } else { 0 };
        if least > most || most - least <= WINDOW {
            return self.shift(term, max_history);
        }
        let start = hint.clamp(least, most);
        let end = start.saturating_add(WINDOW).min(most);
        let newest_row = self.history - 1;
        let first_char = self.row_text(newest_row).chars().next().unwrap_or(' ');
        let second = (self.history >= 2).then(|| {
            let c = self.row_text(newest_row - 1).chars().next().unwrap_or(' ');
            (newest_row - 1, c)
        });
        let mut scratch = Row::default();
        let mut found = None;
        for moved in start..end {
            if let Some(c) = term.first_char(Line(newest_row as i32 - moved as i32 - history as i32))
                && shown(c) != first_char
            {
                continue;
            }
            if let Some((row, expected)) = second
                && row >= moved
                && let Some(c) = term.first_char(Line(row as i32 - moved as i32 - history as i32))
                && shown(c) != expected
            {
                continue;
            }
            if self.history_matches_with(term, moved, &mut scratch) {
                if found.is_some() {
                    return self.shift(term, max_history);
                }
                found = Some(moved);
            }
        }
        found.or_else(|| self.shift(term, max_history))
    }

    /// Exact verification of every kept Scrollback row when sparse sampling found more than one
    /// candidate shift. Bounded in size so we never scan a huge repeated Scrollback under the
    /// terminal lock when copying afresh is safer.
    fn history_matches_all<T>(&self, term: &Term<T>, moved: usize) -> bool {
        let grid = term.grid();
        let history = grid.history_size();
        if moved >= self.history || self.history - moved > history || self.history - moved > 4096 {
            return false;
        }
        let line = |row: usize| Line(row as i32 - moved as i32 - history as i32);
        let mut scratch = Row::default();
        (moved..self.history).all(|row| {
            let grid_row = grid.read_row(line(row), &mut scratch);
            let len = grid_row.line_length().0;
            let grid_wraps = len > 0 && grid_row.cells()[len - 1].flags.contains(Flags::WRAPLINE);
            let snapshot_wraps = self.text.as_bytes().get(self.rows[row].end) != Some(&b'\n');
            snapshot_wraps == grid_wraps && row_equals(grid_row, self.row_text(row))
        })
    }

    /// Whether a distance [`Self::shift`] found earlier still holds, going by a sample of the rows.
    pub fn is_shifted_by<T>(&self, term: &Term<T>, moved: usize) -> bool {
        self.history == 0 || self.history_matches_with(term, moved, &mut Row::default())
    }

    /// Whether the copy's Scrollback rows, moved up by `moved`, are in the grid's Scrollback.
    fn history_matches_with<T>(&self, term: &Term<T>, moved: usize, scratch: &mut Row<Cell>) -> bool {
        let grid = term.grid();
        let history = grid.history_size();
        if moved >= self.history {
            // All of them dropped off: nothing to compare, nothing to keep.
            return moved == self.history;
        }
        if self.history - moved > history {
            return false;
        }
        let line = |row: usize| Line(row as i32 - moved as i32 - history as i32);
        // The newest rows first (where a wrong guess shows soonest), then a few further up.
        let span = self.history - moved;
        let newest = (moved.max(self.history.saturating_sub(SAMPLES))..self.history).rev();
        let spread = [moved, moved + span / 4, moved + span / 2, moved + (span * 3) / 4];
        newest.chain(spread).all(|row| row_equals(grid.read_row(line(row), scratch), self.row_text(row)))
    }

    /// The text of the copy's row `row`.
    pub fn row_text(&self, row: usize) -> &str {
        &self.text[self.rows[row].clone()]
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// The row a byte of the text is in, and where in that row.
    pub fn position(&self, offset: usize) -> (usize, usize) {
        let row = self.rows.partition_point(|r| r.start <= offset).saturating_sub(1);
        (row, offset.saturating_sub(self.rows[row].start))
    }

    /// The byte at `byte` into row `row`, kept within the row.
    pub fn offset(&self, row: usize, byte: usize) -> usize {
        match self.rows.get(row.min(self.rows.len().saturating_sub(1))) {
            Some(range) => range.start.saturating_add(byte).min(range.end),
            None => 0,
        }
    }

    /// The part of each row that `range` covers: (row, byte range within the row).
    pub fn spans(&self, range: Range<usize>) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        self.spans_from(self.position(range.start).0, range)
    }

    /// Like [`Self::spans`], starting at row `first` when the match's first row is already known.
    pub fn spans_from(&self, first: usize, range: Range<usize>) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        self.rows[first..].iter().enumerate().take_while(move |(_, r)| r.start < range.end).filter_map(move |(i, r)| {
            let start = range.start.max(r.start) - r.start;
            let end = range.end.min(r.end) - r.start;
            (start < end).then(|| (first + i, start..end))
        })
    }
}

/// The rows [`Snapshot::refresh`] copied and what to keep of the old copy.
pub struct Fresh {
    keep: Range<usize>,
    tail: Snapshot,
    refreshed: Refreshed,
}

/// The cells of a row that hold text, as the copy holds them: up to the last one written, and
/// without the spacer after a wide character or before one that didn't fit at the line's end.
fn text_cells(row: &Row<Cell>) -> impl Iterator<Item = (usize, &Cell)> {
    let len = row.line_length().0;
    // The text ends before the cells a row doesn't store, which are blank.
    row.cells()[..len]
        .iter()
        .enumerate()
        .filter(|(_, cell)| !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER))
}

/// The character a cell holding `c` shows. A tab is shown as blank space.
fn shown(c: char) -> char {
    if c == '\t' { ' ' } else { c }
}

/// Append a row's text. Returns whether the row wraps into the next.
fn push_row(row: &Row<Cell>, out: &mut String) -> bool {
    let len = row.line_length().0;
    if len == 0 {
        return false;
    }
    let cells = &row.cells()[..len];
    out.reserve(len);
    for cell in cells {
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        out.push(shown(cell.c));
        if cell.extra.is_some()
            && let Some(zw) = cell.zerowidth()
        {
            out.extend(zw.iter().copied());
        }
    }
    cells[len - 1].flags.contains(Flags::WRAPLINE)
}

/// Whether a row of the grid holds `text`, stopping at the first difference.
pub fn row_equals(row: &Row<Cell>, text: &str) -> bool {
    // A row's text ends before the cells it doesn't store (see `text_cells`), so a text that
    // goes on past them doesn't match.
    let cells = row.cells();
    if text.is_empty() {
        let len = row.line_length().0;
        return cells[..len]
            .iter()
            .all(|cell| cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER));
    }
    if text.is_ascii() && cells.len() < text.len() {
        return false;
    }
    let mut rest = text.chars();
    let mut col = 0;
    let mut last_matched = 0;
    while let Some(expected) = rest.next() {
        while col < cells.len()
            && cells[col].flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            col += 1;
        }
        let Some(cell) = cells.get(col) else { return false };
        if shown(cell.c) != expected {
            return false;
        }
        if cell.extra.is_some()
            && let Some(zw) = cell.zerowidth()
        {
            for &c in zw {
                if rest.next() != Some(c) {
                    return false;
                }
            }
        }
        last_matched = col;
        col += 1;
    }
    // Check `line_length` only once every character of `text` matched, so wrong guesses in
    // `Snapshot::shift` reject on column 0 without scanning trailing spaces from the right.
    let len = row.line_length().0;
    last_matched < len
        && cells[col..len]
            .iter()
            .all(|cell| cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER))
}

/// The columns a byte range of a row's text covers.
pub fn columns(row: &Row<Cell>, bytes: Range<usize>) -> Option<Range<usize>> {
    let (mut at, mut first, mut end) = (0, None, None);
    for (col, cell) in text_cells(row) {
        let len = shown(cell.c).len_utf8() + cell.zerowidth().map_or(0, |z| z.iter().map(|c| c.len_utf8()).sum::<usize>());
        if at >= bytes.end {
            break;
        }
        if at + len > bytes.start {
            first.get_or_insert(col);
            end = Some(col + if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 });
        }
        at += len;
    }
    Some(first?..end?)
}

/// A match on the grid: its first and last cell, for selecting it.
pub fn grid_span<T>(term: &Term<T>, snapshot: &Snapshot, range: Range<usize>, moved: usize) -> Option<(Point, Point)> {
    let grid = term.grid();
    let line = |row: usize| Line(row as i32 - moved as i32 - grid.history_size() as i32);
    let mut cells = snapshot.spans(range).map(|(row, bytes)| {
        let line = line(row);
        if line < grid.topmost_line() || line > grid.bottommost_line() || !row_equals(&grid[line], snapshot.row_text(row)) {
            return None;
        }
        columns(&grid[line], bytes).map(|cols| (line, cols))
    });
    let (first_line, first_cols) = cells.next()??;
    let mut last = (first_line, first_cols.clone());
    for cell in cells {
        last = cell?;
    }
    Some((Point::new(first_line, Column(first_cols.start)), Point::new(last.0, Column(last.1.end - 1))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize, history: usize) -> (Term<VoidListener>, Processor) {
        let config = Config { scrolling_history: history, ..Config::default() };
        (Term::new(config, &TermSize::new(cols, rows), VoidListener), Processor::new())
    }

    fn print(term: &mut Term<VoidListener>, parser: &mut Processor, text: &str) {
        parser.advance(term, text.replace('\n', "\r\n").as_bytes());
    }

    fn query(text: &str) -> Regex {
        Query { text: text.into(), ..Query::default() }.compile().unwrap().unwrap()
    }

    /// Where each match is on the grid now: (line, first column, last column).
    fn found(term: &Term<VoidListener>, snapshot: &Snapshot, matches: &Matches) -> Vec<(i32, usize, usize)> {
        matches
            .ranges
            .iter()
            .map(|m| {
                let (start, end) = grid_span(term, snapshot, m.clone(), 0).expect("match on the grid");
                assert_eq!(start.line, end.line, "single-line match");
                (start.line.0, start.column.0, end.column.0)
            })
            .collect()
    }

    #[test]
    fn finds_text_in_the_scrollback_and_on_screen() {
        let (mut term, mut p) = term(40, 5, 1000);
        for i in 0..20 {
            print(&mut term, &mut p, &format!("line {i} ok\n"));
        }
        print(&mut term, &mut p, "boom: ERROR here\n$ ");
        let snapshot = Snapshot::copy(&term);
        assert_eq!(snapshot.history, term.grid().history_size());
        let matches = Matches::find(&snapshot, &query("error"));
        assert_eq!(matches.total, 1);
        // Case-insensitive by default. The line is the last but one: the prompt is below it.
        assert_eq!(found(&term, &snapshot, &matches), vec![(3, 6, 10)]);
        let matches = Matches::find(&snapshot, &query("line 1"));
        // line 1, line 10..19
        assert_eq!(matches.total, 11);
        assert_eq!(matches.starts, [1, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19]);
        assert!(matches.ranges.iter().zip(&matches.starts).all(|(m, &row)| snapshot.position(m.start).0 == row));
        assert_eq!(found(&term, &snapshot, &matches)[0].0, -(term.grid().history_size() as i32) + 1);
    }

    #[test]
    fn case_and_regular_expressions() {
        let (mut term, mut p) = term(40, 5, 100);
        print(&mut term, &mut p, "Error error ERROR\nid=42 id=7\n");
        let snapshot = Snapshot::copy(&term);
        let count = |q: Query| Matches::find(&snapshot, &q.compile().unwrap().unwrap()).total;
        assert_eq!(count(Query { text: "error".into(), ..Default::default() }), 3);
        assert_eq!(count(Query { text: "Error".into(), case_sensitive: true, ..Default::default() }), 1);
        assert_eq!(count(Query { text: r"id=\d+".into(), regex: true, ..Default::default() }), 2);
        // Literal text is taken as it is.
        assert_eq!(count(Query { text: r"id=\d+".into(), ..Default::default() }), 0);
        assert_eq!(count(Query { text: "^id".into(), regex: true, ..Default::default() }), 1);
        assert!(Query { text: "(".into(), regex: true, ..Default::default() }.compile().is_err());
        assert_eq!(Query::default().compile().unwrap().map(|r| r.to_string()), None);
    }

    #[test]
    fn a_match_spans_a_wrapped_line_and_wide_characters() {
        let (mut term, mut p) = term(10, 5, 100);
        print(&mut term, &mut p, "abcdefgh-NEEDLE-xyz\n漢字x\n");
        let snapshot = Snapshot::copy(&term);
        let matches = Matches::find(&snapshot, &query("needle"));
        let (start, end) = grid_span(&term, &snapshot, matches.ranges[0].clone(), 0).unwrap();
        assert_eq!((start.line.0, start.column.0), (0, 9));
        assert_eq!((end.line.0, end.column.0), (1, 4));
        // Each wide character covers two columns.
        let matches = Matches::find(&snapshot, &query("字x"));
        let (start, end) = grid_span(&term, &snapshot, matches.ranges[0].clone(), 0).unwrap();
        assert_eq!((start.line.0, start.column.0, end.column.0), (2, 2, 4));
    }

    /// Lines the terminal keeps as bytes are copied without their cells, to the same text.
    #[test]
    fn lines_kept_as_bytes_are_copied_as_their_cells_read() {
        let (mut term, mut p) = term(20, 4, 5000);
        let kinds = [
            "plain", "", "   ", "ends in blanks   ", "\x1b[31mred\x1b[0m and \x1b[44mblue   \x1b[0m", "wraps past the end of the row, twice over",
            "wraps in blanks          x", "a blank wraps       ", "a blank wraps        \x1b[1m  ", "wide 漢字 at the end of 漢字漢字", "a\tb", "e\u{301}tude",
        ];
        let output: String = (0..3000).map(|i| format!("{}\n", kinds[i % kinds.len()])).collect();
        print(&mut term, &mut p, &output);
        let grid = term.grid();
        let lines = || (grid.topmost_line().0..=grid.bottommost_line().0).map(Line);
        let raw = lines().filter(|&line| grid.is_raw(line)).count();
        assert!(raw > 500, "only {raw} of {} lines", grid.total_lines());
        let (mut text, mut rows, mut scratch) = (String::new(), vec![], Row::default());
        for line in lines() {
            let start = text.len();
            let wraps = push_row(grid.read_row(line, &mut scratch), &mut text);
            rows.push(start..text.len());
            if !wraps {
                text.push('\n');
            }
        }
        let copy = Snapshot::copy(&term);
        assert_eq!(copy.rows, rows);
        assert!(copy.text == text);
    }

    #[test]
    fn refreshing_copies_only_new_rows_until_the_scrollback_is_full() {
        let (mut term, mut p) = term(30, 4, 1000);
        for i in 0..50 {
            print(&mut term, &mut p, &format!("first {i}\n"));
        }
        let old = Snapshot::copy(&term);
        for i in 0..30 {
            print(&mut term, &mut p, &format!("second {i}\n"));
        }
        let fresh = old.refresh(&term, 1000);
        // Rows that were in the Scrollback are kept; the old screen and what followed is copied.
        assert_eq!(fresh.keep, 0..old.history);
        let (new, refreshed) = old.assemble(fresh);
        assert_eq!(refreshed, Refreshed::Moved(0));
        let whole = Snapshot::copy(&term);
        assert_eq!(new.text, whole.text);
        assert_eq!(new.rows, whole.rows);
        assert_eq!(new.history, whole.history);
    }

    #[test]
    fn refreshing_a_full_scrollback_finds_how_far_rows_moved() {
        let (mut term, mut p) = term(30, 4, 40);
        for i in 0..100 {
            print(&mut term, &mut p, &format!("log {i}\n"));
        }
        assert_eq!(term.grid().history_size(), 40);
        let old = Snapshot::copy(&term);
        for i in 100..113 {
            print(&mut term, &mut p, &format!("log {i}\n"));
        }
        assert_eq!(old.shift(&term, 40), Some(13));
        let (new, refreshed) = old.assemble(old.refresh(&term, 40));
        assert_eq!(refreshed, Refreshed::Moved(13));
        let whole = Snapshot::copy(&term);
        assert_eq!(new.text, whole.text);
        assert_eq!(new.rows, whole.rows);
        // The matches line up with the grid again.
        let matches = Matches::find(&new, &query("log 99"));
        assert_eq!(found(&term, &new, &matches).len(), 1);
    }

    #[test]
    fn a_cleared_or_rewrapped_grid_is_copied_anew() {
        let (mut term, mut p) = term(30, 4, 1000);
        for i in 0..20 {
            print(&mut term, &mut p, &format!("row {i}\n"));
        }
        let old = Snapshot::copy(&term);
        // `clear`: the screen and the Scrollback (ED 3) are erased.
        print(&mut term, &mut p, "\x1b[H\x1b[2J\x1b[3Jfresh\n");
        let (new, refreshed) = old.assemble(old.refresh(&term, 1000));
        assert_eq!(refreshed, Refreshed::Anew);
        assert_eq!(new.text, Snapshot::copy(&term).text);

        let old = Snapshot::copy(&term);
        term.resize(TermSize::new(20, 4));
        assert_eq!(old.shift(&term, 1000), None);
        let (_, refreshed) = old.assemble(old.refresh(&term, 1000));
        assert_eq!(refreshed, Refreshed::Anew);
    }

    #[test]
    fn a_changed_screen_row_is_not_shown_as_a_match() {
        let (mut term, mut p) = term(30, 4, 100);
        print(&mut term, &mut p, "$ find me\n");
        let snapshot = Snapshot::copy(&term);
        let matches = Matches::find(&snapshot, &query("find"));
        assert!(grid_span(&term, &snapshot, matches.ranges[0].clone(), 0).is_some());
        // The program redraws the screen.
        print(&mut term, &mut p, "\x1b[Hsomething else");
        assert!(grid_span(&term, &snapshot, matches.ranges[0].clone(), 0).is_none());
    }

    #[test]
    fn the_match_shown_first_is_the_nearest_one_above() {
        let matches = Matches { ranges: vec![0..2, 10..12, 20..22], total: 3, ..Matches::default() };
        assert_eq!(matches.at_or_before(15), Some(1));
        assert_eq!(matches.at_or_before(10), Some(1));
        assert_eq!(matches.at_or_before(100), Some(2));
        // Nothing above: the newest.
        let matches = Matches { ranges: vec![10..12, 20..22], total: 2, ..Matches::default() };
        assert_eq!(matches.at_or_before(5), Some(1));
        assert_eq!(Matches::default().at_or_before(5), None);
    }

    #[test]
    fn only_the_newest_matches_are_kept() {
        let (mut term, mut p) = term(20, 4, 300_000);
        print(&mut term, &mut p, &"x\n".repeat(MAX_MATCHES + 7));
        let snapshot = Snapshot::copy(&term);
        let matches = Matches::find(&snapshot, &query("x"));
        assert_eq!(matches.total, MAX_MATCHES + 7);
        assert_eq!(matches.ranges.len(), MAX_MATCHES);
        assert_eq!(matches.ordinal(0), 8);
        assert_eq!(matches.ordinal(MAX_MATCHES - 1), MAX_MATCHES + 7);
        assert_eq!(matches.ranges.last().unwrap().start, snapshot.text.rfind('x').unwrap());
        assert_eq!(matches.starts.len(), MAX_MATCHES);
        assert_eq!(*matches.starts.last().unwrap(), snapshot.position(snapshot.text.rfind('x').unwrap()).0);
    }

    #[test]
    fn row_equals_handles_empty_trailing_spaces_wide_chars_and_combining_marks() {
        let (mut term, mut p) = term(12, 6, 100);
        print(&mut term, &mut p, "hello\n\n漢字x\ncafe\u{0301}\nabcdefghijklXY");
        let grid = term.grid();
        assert!(row_equals(&grid[Line(0)], "hello"));
        assert!(!row_equals(&grid[Line(0)], "hello "));
        assert!(!row_equals(&grid[Line(0)], "hell"));
        assert!(!row_equals(&grid[Line(0)], "world"));
        assert!(row_equals(&grid[Line(1)], ""));
        assert!(!row_equals(&grid[Line(1)], " "));
        assert!(row_equals(&grid[Line(2)], "漢字x"));
        assert!(!row_equals(&grid[Line(2)], "漢字"));
        assert!(!row_equals(&grid[Line(2)], "漢字x "));
        assert!(row_equals(&grid[Line(3)], "cafe\u{0301}"));
        assert!(!row_equals(&grid[Line(3)], "cafe"));
        assert!(row_equals(&grid[Line(4)], "abcdefghijkl"));
        assert!(row_equals(&grid[Line(5)], "XY"));
    }

    /// A pattern as the search bar builds it.
    fn pattern(text: &str) -> Regex {
        Query { text: text.into(), regex: true, ..Query::default() }.compile().unwrap().unwrap()
    }

    fn same(found: &Matches, expected: &Matches, context: &str) {
        assert_eq!(found.total, expected.total, "total: {context}");
        assert_eq!(found.ranges, expected.ranges, "ranges: {context}");
        assert_eq!(found.starts, expected.starts, "starts: {context}");
    }

    /// Refresh `old` after `output` and check that the matches found from the old ones are the
    /// ones a whole search finds. Returns the new copy and its matches, and whether only the new
    /// rows were searched.
    fn refresh_and_check(
        term: &Term<VoidListener>,
        max_history: usize,
        old: &Snapshot,
        prior: &Matches,
        regex: &Regex,
        keep: usize,
        context: &str,
    ) -> (Snapshot, Matches, bool) {
        let (new, refreshed) = old.assemble(old.refresh(term, max_history));
        let expected = Matches::find_keeping(&new, regex, keep);
        let followed = prior.follow(old, &new, refreshed, regex, keep);
        let incremental = followed.is_some();
        let found = prior.refind_keeping(old, &new, refreshed, regex, keep);
        same(&found, &expected, context);
        if let Some(followed) = followed {
            same(&followed, &expected, context);
        }
        (new, found, incremental)
    }

    #[test]
    fn scanning_from_a_point_finds_what_find_iter_finds() {
        let text = "ab a\nb ab\n\nxx ab-ab 漢a\naaa";
        for p in [r"a", r"a*", r"\b", r"^", r"$", r"\bab\b", r"a|ab", r"ab|a", r"(?:)", r"漢?a", r"\Aa", r"a\z"] {
            let regex = pattern(p);
            let mut found = Vec::new();
            scan(text, 0, &regex, |m| found.push(m));
            let expected: Vec<_> = regex.find_iter(text).filter(|m| !m.is_empty()).map(|m| m.range()).collect();
            assert_eq!(found, expected, "{p}");
        }
    }

    #[test]
    fn patterns_that_match_a_line_break_are_told_apart() {
        for p in [r"a\nb", r"\s", r"[^a]", r"(?s)a.b", r"\W", r"\D+", r"[[:space:]]", r"\x0A", r"(a|\n)"] {
            assert!(crosses_lines(&pattern(p)), "{p}");
        }
        for p in [r"error", r"^a$", r"\bfoo\b", r"a.b", r"\w+", r"\d+ms", r"[a-z ]+", r"\S+", r"\A\z", r"(?:\n){0}a"] {
            assert!(!crosses_lines(&pattern(p)), "{p}");
        }
        // Literal text is escaped; a literal line break still crosses.
        assert!(!crosses_lines(&query("a.b(")));
    }

    #[test]
    fn new_output_is_searched_without_searching_the_scrollback_again() {
        let (mut term, mut p) = term(30, 4, 1000);
        for i in 0..50 {
            print(&mut term, &mut p, &format!("log {i} ok\n"));
        }
        let regex = query("log 4");
        let old = Snapshot::copy(&term);
        let prior = Matches::find(&old, &regex);
        assert_eq!(prior.total, 11);
        for i in 50..60 {
            print(&mut term, &mut p, &format!("log {} ok\n", i - 10));
        }
        let (new, found, incremental) = refresh_and_check(&term, 1000, &old, &prior, &regex, MAX_MATCHES, "append");
        assert!(incremental);
        assert_eq!(found.total, 21);
        assert_eq!(found.ranges[..11], prior.ranges[..]);
        assert_eq!(*found_in(&new, &found).last().unwrap(), "log 4");
    }

    fn found_in<'a>(snapshot: &'a Snapshot, matches: &Matches) -> Vec<&'a str> {
        matches.ranges.iter().map(|m| &snapshot.text()[m.clone()]).collect()
    }

    #[test]
    fn rows_dropping_off_a_full_scrollback_take_their_matches_along() {
        let (mut term, mut p) = term(30, 4, 40);
        for i in 0..100 {
            print(&mut term, &mut p, &format!("log {i}\n"));
        }
        let old = Snapshot::copy(&term);
        for i in 100..113 {
            print(&mut term, &mut p, &format!("log {i}\n"));
        }
        // Rows "log 57" to "log 69" drop off the top.
        assert_eq!(old.shift(&term, 40), Some(13));
        let cases = [("log 5", 3, 0), ("log 6", 10, 0), ("log 7", 10, 10), ("log 10", 0, 10), ("log 11", 0, 3)];
        for (text, before, after) in cases {
            let regex = query(text);
            let prior = Matches::find(&old, &regex);
            assert_eq!(prior.total, before, "{text}");
            let (_, found, incremental) = refresh_and_check(&term, 40, &old, &prior, &regex, MAX_MATCHES, text);
            assert!(incremental, "{text}");
            assert_eq!(found.total, after, "{text}");
        }
    }

    #[test]
    fn a_wrapped_row_at_either_end_of_the_kept_rows_is_searched_again() {
        // 10 columns: each line wraps over three rows. With a full Scrollback the top row that
        // drops wraps into the first one kept; the last row kept wraps into the old screen.
        for max_history in [1000, 12, 13] {
            let (mut term, mut p) = term(10, 3, max_history);
            for i in 0..20 {
                print(&mut term, &mut p, &format!("{i:02}-aaaa-bbbb-cccc-dd\n"));
            }
            print(&mut term, &mut p, "ab-ab-ab-ab-ab-ab");
            let old = Snapshot::copy(&term);
            print(&mut term, &mut p, "-ab-ab\nbbbb-cccc-dd\n");
            for p_text in [r"bbbb-cccc", r"^b", r"\bb", r"^\d+", r"c-d", r"\Ab", r"(?-m)^b", r"ab-ab", r"d$", r"\w+"] {
                let regex = pattern(p_text);
                let prior = Matches::find(&old, &regex);
                let context = format!("{p_text} with {max_history} rows of Scrollback");
                let (_, _, incremental) = refresh_and_check(&term, max_history, &old, &prior, &regex, 1000, &context);
                assert!(incremental, "{context}");
            }
        }
    }

    #[test]
    fn patterns_that_can_match_a_line_break_search_everything_again() {
        let (mut term, mut p) = term(20, 4, 1000);
        for i in 0..30 {
            print(&mut term, &mut p, &format!("a{i}\nb\n"));
        }
        let old = Snapshot::copy(&term);
        print(&mut term, &mut p, "a\nb tail\n");
        for p_text in [r"a\d*\nb", r"(?s)b.a", r"\s+", r"[^x]+"] {
            let regex = pattern(p_text);
            let prior = Matches::find(&old, &regex);
            let (_, _, incremental) = refresh_and_check(&term, 1000, &old, &prior, &regex, MAX_MATCHES, p_text);
            assert!(!incremental, "{p_text}");
        }
    }

    #[test]
    fn the_newest_matches_kept_and_the_count_stay_right_past_the_limit() {
        // A full Scrollback dropping rows with more matches than are kept.
        for keep in [1, 3, 7, 40, 1000] {
            let (mut term, mut p) = term(12, 3, 60);
            for i in 0..90 {
                print(&mut term, &mut p, &format!("x{i} x\n"));
            }
            let regex = query("x");
            let mut old = Snapshot::copy(&term);
            let mut prior = Matches::find_keeping(&old, &regex, keep);
            let mut incremental = 0;
            for round in 0..12 {
                for i in 0..round * 3 {
                    print(&mut term, &mut p, &format!("{}x\n", "y".repeat(i % 5)));
                }
                let context = format!("keep {keep}, round {round}");
                let (new, found, followed) = refresh_and_check(&term, 60, &old, &prior, &regex, keep, &context);
                incremental += followed as usize;
                (old, prior) = (new, found);
            }
            assert!(incremental > 8, "keep {keep}: {incremental}");
        }
    }

    #[test]
    fn the_match_stepped_to_stays_put_as_output_streams_in() {
        let (mut term, mut p) = term(20, 4, 50);
        for i in 0..80 {
            print(&mut term, &mut p, &format!("hit {i}\n"));
        }
        let regex = query("hit");
        let mut old = Snapshot::copy(&term);
        let mut prior = Matches::find(&old, &regex);
        let mut current = prior.ranges.len() - 20;
        let wanted = old.row_text(old.position(prior.ranges[current].start).0).to_string();
        for round in 0..5 {
            for i in 0..3 {
                print(&mut term, &mut p, &format!("hit new {round} {i}\n"));
            }
            let fresh = old.refresh(&term, 50);
            let (new, refreshed) = old.assemble(fresh);
            let found = prior.refind(&old, &new, refreshed, &regex);
            // As the search bar does: the match's row and byte, moved with the rows.
            let (row, byte) = old.position(prior.ranges[current].start);
            let Refreshed::Moved(moved) = refreshed else { panic!("rows moved") };
            current = found.at_or_before(new.offset(row - moved, byte)).unwrap();
            let (row, _) = new.position(found.ranges[current].start);
            assert_eq!(new.row_text(row), wanted, "round {round}");
            (old, prior) = (new, found);
        }
    }

    /// A small random number generator, so the test below is the same every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self, below: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % below as u64) as usize
        }
    }

    fn random_output(rng: &mut Rng) -> String {
        const PIECES: [&str; 12] = ["a", "b", "ab", " ", "-", "a b", "漢", "x", "\n", "\n", "aaaa", "b-"];
        let mut out = String::new();
        for _ in 0..rng.next(60) {
            out.push_str(PIECES[rng.next(PIECES.len())]);
        }
        match rng.next(20) {
            // A program moving the cursor up and writing over the screen.
            0 => out.push_str("\x1b[2Aab"),
            1 => out.push_str("\x1b[H\x1b[2J"),
            // `clear`, Scrollback and all.
            2 => out.push_str("\x1b[3J"),
            _ => {}
        }
        out
    }

    #[test]
    fn refinding_matches_a_whole_search_over_random_output() {
        const PATTERNS: [&str; 24] = [
            "a", "ab", "b a", r"\bab\b", r"^a", r"b$", r"a+", r"a*", r"(?-m)^a", r"\Aa", r"b\z", r"(?-m)b$", r"a|ab",
            r"ab|a", r"a(?:b*-)?", r"\w+", "漢a?", r"\B", r"\s", r"b\na", r"(?s)a.b", r"[^-]+", r"^$", r"x\b",
        ];
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut incremental = 0;
        for case in 0..60 {
            let cols = 4 + rng.next(10);
            let max_history = [5, 20, 200][rng.next(3)];
            let (mut term, mut p) = term(cols, 2 + rng.next(4), max_history);
            print(&mut term, &mut p, &random_output(&mut rng).repeat(1 + rng.next(4)));
            let regexes: Vec<_> = (0..4).map(|_| PATTERNS[rng.next(PATTERNS.len())]).collect();
            let keep = [2, 5, 1000][rng.next(3)];
            let mut old = Snapshot::copy(&term);
            let mut priors: Vec<_> = regexes.iter().map(|r| Matches::find_keeping(&old, &pattern(r), keep)).collect();
            for round in 0..8 {
                print(&mut term, &mut p, &random_output(&mut rng));
                let (new, refreshed) = old.assemble(old.refresh(&term, max_history));
                for (r, prior) in regexes.iter().zip(&mut priors) {
                    let regex = pattern(r);
                    let expected = Matches::find_keeping(&new, &regex, keep);
                    let context = format!("case {case}, round {round}, {r:?}, {cols} columns, keep {keep}");
                    if let Some(followed) = prior.follow(&old, &new, refreshed, &regex, keep) {
                        incremental += 1;
                        same(&followed, &expected, &context);
                    }
                    let found = prior.refind_keeping(&old, &new, refreshed, &regex, keep);
                    same(&found, &expected, &context);
                    *prior = found;
                }
                old = new;
            }
        }
        println!("{incremental} of {} refreshes searched only the new rows", 60 * 8 * 4);
        // Most refreshes found the matches from the old ones.
        assert!(incremental > 800, "{incremental}");
    }

    #[test]
    fn repeated_lines_in_a_full_scrollback_do_not_corrupt_incremental_refresh() {
        let max_history = 40;
        let (mut term, mut p) = term(40, 5, max_history);
        // Fill scrollback with repeated lines and one rare ERROR line outside the sampled rows.
        for i in 0..50 {
            if i == 17 {
                print(&mut term, &mut p, "ERROR rare failure\n");
            } else {
                print(&mut term, &mut p, "Waiting for connection...\n");
            }
        }
        let old = Snapshot::copy(&term);
        let regex = pattern("ERROR");
        let prior = Matches::find(&old, &regex);
        assert_eq!(prior.total, 1);

        // Push more repeated lines and a second ERROR that scrolls into history.
        for i in 0..8 {
            if i == 1 {
                print(&mut term, &mut p, "ERROR second failure\n");
            } else {
                print(&mut term, &mut p, "Waiting for connection...\n");
            }
        }
        let (new, refreshed) = old.assemble(old.refresh(&term, max_history));
        let fresh_copy = Snapshot::copy(&term);
        assert_eq!(new.text(), fresh_copy.text());
        let expected = Matches::find(&fresh_copy, &regex);
        let refound = prior.refind(&old, &new, refreshed, &regex);
        assert_eq!(expected.total, 2);
        same(&refound, &expected, "repeated full scrollback");
        // `shift_near` must also detect repeated scrollback ambiguity and match `shift`.
        assert_eq!(old.shift_near(&term, max_history, 0), old.shift(&term, max_history));
    }

    #[test]
    fn shift_near_matches_shift_for_small_and_large_jumps() {
        let max_history = 400;
        let (mut term, mut p) = term(40, 4, max_history);
        for i in 0..450 {
            print(&mut term, &mut p, &format!("2026-12-10 row {i}\n"));
        }
        let old = Snapshot::copy(&term);
        assert_eq!(old.shift_near(&term, max_history, 0), Some(0));
        // Small jump within the window.
        for i in 450..470 {
            print(&mut term, &mut p, &format!("2026-12-10 row {i}\n"));
        }
        assert_eq!(old.shift_near(&term, max_history, 0), Some(20));
        assert_eq!(old.shift_near(&term, max_history, 20), Some(20));
        // Large jump past the window falls back cleanly.
        for i in 470..770 {
            print(&mut term, &mut p, &format!("2026-12-10 row {i}\n"));
        }
        assert_eq!(old.shift_near(&term, max_history, 20), Some(320));
        assert_eq!(old.shift_near(&term, max_history, 20), old.shift(&term, max_history));
    }

    /// `cargo test --lib search::tests::bench -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_refinding_after_output_in_a_large_scrollback() {
        use std::time::{Duration, Instant};
        fn best(runs: usize, mut f: impl FnMut()) -> Duration {
            (0..runs)
                .map(|_| {
                    let start = Instant::now();
                    f();
                    start.elapsed()
                })
                .min()
                .unwrap()
        }
        let line = |i: usize| {
            let level = if i.is_multiple_of(997) { "ERROR" } else { "INFO" };
            let (minute, second, worker, took) = (i / 60 % 60, i % 60, i % 16, i % 389);
            format!("2026-12-10T12:{minute:02}:{second:02}Z {level} worker-{worker} GET /api/items/{i} 200 {took}ms\n")
        };
        for (label, max_history) in [("growing", 200_000), ("full", 100_000)] {
            let (mut term, mut p) = term(120, 40, max_history);
            let mut text = String::new();
            for i in 0..100_000 {
                text.push_str(&line(i));
            }
            print(&mut term, &mut p, &text);
            let old = Snapshot::copy(&term);
            let mut more = String::new();
            for i in 100_000..100_050 {
                more.push_str(&line(i));
            }
            print(&mut term, &mut p, &more);
            let (new, refreshed) = old.assemble(old.refresh(&term, max_history));
            println!("{label}: {} rows, {} MB, {refreshed:?}", new.row_count(), new.text().len() / 1_000_000);
            for p_text in ["error", r"\d+ms", r"worker-1\b"] {
                let regex = pattern(p_text);
                let prior = Matches::find(&old, &regex);
                let whole = best(5, || drop(Matches::find(&new, &regex)));
                let refound = best(5, || drop(prior.refind(&old, &new, refreshed, &regex)));
                same(&prior.refind(&old, &new, refreshed, &regex), &Matches::find(&new, &regex), p_text);
                println!(
                    "  {p_text:12} {:>7} matches: whole search {:>8.2?}, new rows only {:>8.2?} ({:.0}x)",
                    Matches::find(&new, &regex).total,
                    whole,
                    refound,
                    whole.as_secs_f64() / refound.as_secs_f64()
                );
            }
        }
    }

    /// `Snapshot::shift` as it was before hoisting `scratch` and adding the second-row check.
    fn shift_baseline<T>(snapshot: &Snapshot, term: &Term<T>, max_history: usize) -> Option<usize> {
        let grid = term.grid();
        if snapshot.columns != grid.columns() || snapshot.alt_screen != term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let history = grid.history_size();
        if snapshot.history == 0 {
            return Some(0);
        }
        let least = snapshot.history.saturating_sub(history);
        let most = if history >= max_history { snapshot.history } else { 0 };
        if least > most {
            return None;
        }
        let history_matches = |moved: usize| {
            if moved >= snapshot.history {
                return moved == snapshot.history;
            }
            if snapshot.history - moved > history {
                return false;
            }
            let line = |row: usize| Line(row as i32 - moved as i32 - history as i32);
            let span = snapshot.history - moved;
            let newest = (moved.max(snapshot.history.saturating_sub(SAMPLES))..snapshot.history).rev();
            let spread = [moved, moved + span / 4, moved + span / 2, moved + (span * 3) / 4];
            let mut scratch = Row::default();
            newest.chain(spread).all(|row| row_equals(grid.read_row(line(row), &mut scratch), snapshot.row_text(row)))
        };
        let newest_row = snapshot.history - 1;
        let first_char = snapshot.row_text(newest_row).chars().next();
        let mut found = None;
        for moved in least..most {
            if let Some(c) = term.first_char(Line(newest_row as i32 - moved as i32 - history as i32))
                && shown(c) != first_char.unwrap_or(' ')
            {
                continue;
            }
            if history_matches(moved) {
                if let Some(first) = found {
                    return snapshot.history_matches_all(term, first).then_some(first);
                }
                found = Some(moved);
            }
        }
        if found.is_some() {
            return found;
        }
        history_matches(most).then_some(most)
    }

    /// `cargo test --lib search::tests::bench_shift -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_shift_in_a_full_scrollback() {
        use std::time::{Duration, Instant};
        let line = |i: usize| {
            let level = if i.is_multiple_of(997) { "ERROR" } else { "INFO" };
            let (minute, second, worker, took) = (i / 60 % 60, i % 60, i % 16, i % 389);
            format!("2026-12-10T12:{minute:02}:{second:02}Z {level} worker-{worker} GET /api/items/{i} 200 {took}ms\n")
        };
        let max_history = 100_000;
        let (mut term, mut p) = term(120, 40, max_history);
        let mut text = String::new();
        for i in 0..100_050 {
            text.push_str(&line(i));
        }
        print(&mut term, &mut p, &text);
        let old = Snapshot::copy(&term);

        fn measure(label: &str, mut f: impl FnMut()) {
            let mut samples: Vec<Duration> = (0..5)
                .map(|_| {
                    let start = Instant::now();
                    f();
                    start.elapsed()
                })
                .collect();
            samples.sort();
            println!("{label:<42} median {:>9.2?}  min {:>9.2?}  max {:>9.2?}", samples[2], samples[0], samples[4]);
        }

        measure("shift baseline (idle, moved=0, 100k)", || {
            assert_eq!(std::hint::black_box(shift_baseline(&old, &term, max_history)), Some(0));
        });
        measure("shift optimized (idle, moved=0, 100k)", || {
            assert_eq!(std::hint::black_box(old.shift(&term, max_history)), Some(0));
        });

        let mut more = String::new();
        for i in 100_050..100_100 {
            more.push_str(&line(i));
        }
        print(&mut term, &mut p, &more);
        measure("shift baseline (moved=50, 100k)", || {
            assert_eq!(std::hint::black_box(shift_baseline(&old, &term, max_history)), Some(50));
        });
        measure("shift optimized (moved=50, 100k)", || {
            assert_eq!(std::hint::black_box(old.shift(&term, max_history)), Some(50));
        });
        measure("refresh (moved=50, 100k full)", || {
            let fresh = std::hint::black_box(old.refresh(&term, max_history));
            assert_eq!(fresh.refreshed, Refreshed::Moved(50));
        });
    }
}