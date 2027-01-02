//! A specialized 2D grid implementation optimized for use in a terminal.

use std::cmp::{max, min};
use std::collections::VecDeque;
use std::ops::{Bound, Deref, Index, IndexMut, Range, RangeBounds};
use std::sync::Arc;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::index::{Column, Line, Point};
use crate::term::cell::{Flags, ResetDiscriminant};
use crate::vte::ansi::{CharsetIndex, StandardCharset};

pub(crate) mod raw;
pub mod resize;
mod row;
mod storage;
#[cfg(test)]
mod tests;

use self::raw::{Codec, RawLine, Slot};
pub use self::row::{Cells, Row};
use self::storage::Storage;

/// Komando patch: where a grid's new rows come from.
///
/// While the history grows, the grid asks its row source for the fresh rows it would otherwise
/// build itself with [`Row::new`], and builds whatever the source doesn't hand over.
pub trait RowSource<T>: Send + Sync + std::fmt::Debug {
    /// Append at most `count` rows to `rows`, each exactly as `Row::new(columns)` makes it; the
    /// grid builds any it doesn't get. `rows_left` is the most rows the grid may ask for after
    /// these: zero once the history is full. A `count` of zero asks for nothing and only reports
    /// `columns` and `rows_left` after a resize or a change of the history's size.
    fn take_rows(&self, columns: usize, count: usize, rows_left: usize, rows: &mut Vec<Row<T>>);

    /// Komando patch: rows recycled from the top of a full history, for blank ones. Take the
    /// rows in `used` (any of them may be of another width) and append up to `used.len()`
    /// rows to `fresh` that are blank, each as `Row::reset` with a default cell leaves it, and
    /// `columns` wide. The grid clears its recycled rows itself while it gets none.
    fn exchange(&self, columns: usize, used: &mut Vec<Row<T>>, fresh: &mut Vec<Row<T>>) {
        let _ = (columns, used, fresh);
    }
}

pub trait GridCell: Sized + 'static {
    /// Check if the cell contains any content.
    fn is_empty(&self) -> bool;

    /// Komando patch: the cell `Default` makes, which a row's cells it doesn't store are (see
    /// `Row::trim`).
    fn blank() -> &'static Self;

    /// Perform an opinionated cell reset based on a template cell.
    fn reset(&mut self, template: &Self);

    fn flags(&self) -> &Flags;
    fn flags_mut(&mut self) -> &mut Flags;
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cursor<T> {
    /// The location of this cursor.
    pub point: Point,

    /// Template cell when using this cursor.
    pub template: T,

    /// Currently configured graphic character sets.
    pub charsets: Charsets,

    /// Tracks if the next call to input will need to first handle wrapping.
    ///
    /// This is true after the last column is set with the input function. Any function that
    /// implicitly sets the line or column needs to set this to false to avoid wrapping twice.
    ///
    /// Tracking `input_needs_wrap` makes it possible to not store a cursor position that exceeds
    /// the number of columns, which would lead to index out of bounds when interacting with arrays
    /// without sanitization.
    pub input_needs_wrap: bool,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Charsets([StandardCharset; 4]);

impl Index<CharsetIndex> for Charsets {
    type Output = StandardCharset;

    fn index(&self, index: CharsetIndex) -> &StandardCharset {
        &self.0[index as usize]
    }
}

impl IndexMut<CharsetIndex> for Charsets {
    fn index_mut(&mut self, index: CharsetIndex) -> &mut StandardCharset {
        &mut self.0[index as usize]
    }
}

#[derive(Debug, Copy, Clone)]
pub enum Scroll {
    Delta(i32),
    PageUp,
    PageDown,
    Top,
    Bottom,
}

/// Grid based terminal content storage.
///
/// ```notrust
/// ┌─────────────────────────┐  <-- max_scroll_limit + lines
/// │                         │
/// │      UNINITIALIZED      │
/// │                         │
/// ├─────────────────────────┤  <-- self.raw.inner.len()
/// │                         │
/// │      RESIZE BUFFER      │
/// │                         │
/// ├─────────────────────────┤  <-- self.history_size() + lines
/// │                         │
/// │     SCROLLUP REGION     │
/// │                         │
/// ├─────────────────────────┤v lines
/// │                         │|
/// │     VISIBLE  REGION     │|
/// │                         │|
/// ├─────────────────────────┤^ <-- display_offset
/// │                         │
/// │    SCROLLDOWN REGION    │
/// │                         │
/// └─────────────────────────┘  <-- zero
///                           ^
///                        columns
/// ```
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Grid<T> {
    /// Current cursor for writing data.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub cursor: Cursor<T>,

    /// Last saved cursor.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub saved_cursor: Cursor<T>,

    /// Lines in the grid. Each row holds a list of cells corresponding to the
    /// columns in that row.
    raw: Storage<T>,

    /// Number of columns.
    columns: usize,

    /// Number of visible lines.
    lines: usize,

    /// Offset of displayed area.
    ///
    /// If the displayed region isn't at the bottom of the screen, it stays
    /// stationary while more text is emitted. The scrolling implementation
    /// updates this offset accordingly.
    display_offset: usize,

    /// Maximum number of lines in history.
    max_scroll_limit: usize,

    /// Komando patch: history rows a clear hid, oldest first, until `restore_history` puts them
    /// back. Together with the history they never hold more than `max_scroll_limit` rows.
    #[cfg_attr(feature = "serde", serde(skip))]
    hidden: VecDeque<Slot<T>>,

    /// Komando patch: how many of the newest history rows scrolled in since `trim_history` last
    /// went through them (it may count more rows than the history has).
    #[cfg_attr(feature = "serde", serde(skip))]
    untrimmed: usize,

    /// Komando patch: how many of the newest hidden rows `trim_history` has yet to go through (it
    /// may count more than there are).
    #[cfg_attr(feature = "serde", serde(skip))]
    untrimmed_hidden: usize,
}

impl<T: GridCell + Default + PartialEq> Grid<T> {
    pub fn new(lines: usize, columns: usize, max_scroll_limit: usize) -> Grid<T> {
        Grid {
            raw: Storage::with_capacity(lines, columns),
            max_scroll_limit,
            display_offset: 0,
            hidden: VecDeque::new(),
            untrimmed: 0,
            untrimmed_hidden: 0,
            saved_cursor: Cursor::default(),
            cursor: Cursor::default(),
            lines,
            columns,
        }
    }

    /// Update the size of the scrollback history.
    pub fn update_history(&mut self, history_size: usize) {
        let current_history_size = self.history_size();
        if current_history_size > history_size {
            self.raw.shrink_lines(current_history_size - history_size);
        }
        self.display_offset = min(self.display_offset, history_size);
        self.max_scroll_limit = history_size;
        self.trim_hidden();
        self.report_rows_left();
    }

    pub fn scroll_display(&mut self, scroll: Scroll) {
        self.display_offset = match scroll {
            Scroll::Delta(count) => {
                min(max((self.display_offset as i32) + count, 0) as usize, self.history_size())
            },
            Scroll::PageUp => min(self.display_offset + self.lines, self.history_size()),
            Scroll::PageDown => self.display_offset.saturating_sub(self.lines),
            Scroll::Top => self.history_size(),
            Scroll::Bottom => 0,
        };
    }

    fn increase_scroll_limit(&mut self, count: usize) -> bool {
        let count = min(count, self.max_scroll_limit - self.history_size());
        if count != 0 {
            self.raw.initialize(count, self.columns);
            // Komando patch: new history pushes out the oldest hidden rows.
            self.trim_hidden();
            true
        } else {
            false
        }
    }

    /// Komando patch: print raw `lines` on the blank bottom line, scrolling up by one after each,
    /// as `scroll_up_one_fast` would. The bottom line is blank again after.
    pub(crate) fn push_raw(&mut self, lines: &[RawLine], bytes: &[u8]) {
        let count = lines.len();
        if self.display_offset != 0 {
            self.display_offset = min(self.display_offset + count, self.max_scroll_limit);
        }
        let grow = min(count, self.max_scroll_limit - self.history_size());
        let max_rows = self.max_scroll_limit.saturating_add(self.lines);
        self.raw.push_raw(lines, bytes, self.columns, (grow, max_rows));
        if grow != 0 {
            self.trim_hidden();
        }
        self.note_new_history(count);
    }

    /// Komando patch: how rows are kept as bytes. Without it they aren't.
    pub(crate) fn set_codec(&mut self, codec: Codec<T>) {
        self.raw.raw_store().set_codec(codec);
    }

    /// Komando patch: give back the memory the row at `line` doesn't need: the cells made of a
    /// raw line, all its cells with `trim` if bytes can stand in for them, the blank end of its
    /// line if not, or what its allocation has left.
    pub fn compact_row(&mut self, line: Line, trim: bool) {
        if (trim || self.is_raw(line)) && self.raw.pack(line, self.columns) {
            return;
        }
        let row = &mut self.raw[line];
        if !trim || !row.trim() {
            row.shrink_to_fit();
        }
    }

    /// Komando patch: count rows that scrolled from the screen into the history, for
    /// `trim_history`. Trimming them right away made the parser several times slower: a
    /// trimmed row needs an allocation of its own, and allocating and freeing one per line cost
    /// more than parsing the line.
    #[inline(always)]
    fn note_new_history(&mut self, count: usize) {
        self.untrimmed = self.untrimmed.saturating_add(count);
    }

    /// Komando patch: go through up to `max_rows` of the rows that scrolled into the history since
    /// the last call and keep each as bytes (see `grid::raw`), or, where they can't stand in for
    /// it, store it only up to its blank end (see `Row::trim`).
    /// Returns how many such rows are left. For when output pauses: it costs about as much as
    /// parsing the lines did.
    ///
    /// The hidden rows go first: a program that clears the screen for every frame fills them with
    /// rows that were on the screen, each stored in full.
    pub fn trim_history(&mut self, max_rows: usize) -> usize {
        let hidden = min(self.untrimmed_hidden, self.hidden.len());
        let count = min(hidden, max_rows);
        let first = self.hidden.len() - hidden;
        for slot in self.hidden.range_mut(first..first + count) {
            if !self.raw.raw_store().pack(slot, self.columns) {
                self.raw.raw_store().row_mut(slot).trim();
            }
        }
        self.untrimmed_hidden = hidden - count;
        let max_rows = max_rows - count;

        let pending = min(self.untrimmed, self.history_size());
        let count = min(pending, max_rows);
        // The oldest of them first, so the ones left are still the newest rows.
        for line in (pending - count + 1..=pending).rev() {
            let line = Line(-(line as i32));
            if !self.raw.pack(line, self.columns) {
                self.raw[line].trim();
            }
        }
        self.untrimmed = pending - count;
        let left = self.untrimmed + self.untrimmed_hidden;
        if left == 0 {
            self.raw.raw_store().release_spare();
            self.raw.drop_spare_rows();
        }
        left
    }

    /// Komando patch: the most rows the history holds.
    pub fn history_limit(&self) -> usize {
        self.max_scroll_limit
    }

    /// Komando patch: how many rows `trim_history` has yet to go through.
    pub fn untrimmed_history(&self) -> usize {
        min(self.untrimmed, self.history_size()) + min(self.untrimmed_hidden, self.hidden.len())
    }

    /// Komando patch: drop the oldest hidden rows the Scrollback no longer has room for.
    #[inline]
    fn trim_hidden(&mut self) {
        if self.hidden.is_empty() {
            return;
        }
        let over = (self.history_size() + self.hidden.len()).saturating_sub(self.max_scroll_limit);
        if over != 0 {
            for mut slot in self.hidden.drain(..over.min(self.hidden.len())) {
                self.raw.raw_store().release(&mut slot);
            }
        }
    }

    /// Komando patch: hide the whole history, as if a clear had erased it, until
    /// `restore_history` brings it back.
    pub fn hide_history(&mut self) {
        if self.history_size() == 0 {
            return;
        }
        // The newest hidden row must not wrap into the row after it, or a reflow would join them.
        let last = self.last_column();
        self.raw[Line(-1)][last].flags_mut().remove(Flags::WRAPLINE);
        // Older hidden rows still to be trimmed have all of these after them.
        self.untrimmed_hidden = match min(self.untrimmed_hidden, self.hidden.len()) {
            0 => min(self.untrimmed, self.history_size()),
            pending => pending + self.history_size(),
        };
        self.hidden.extend(self.raw.take_history());
        self.display_offset = 0;
        self.untrimmed = 0;
        self.report_rows_left();
    }

    /// Komando patch: rows a clear hid (see `hide_history`).
    pub fn hidden_history(&self) -> usize {
        self.hidden.len()
    }

    /// Komando patch: put the hidden rows back above the history. The view stays where it is.
    pub fn restore_history(&mut self) {
        if self.hidden.is_empty() {
            return;
        }
        self.trim_hidden();
        let rows = std::mem::take(&mut self.hidden);
        self.raw.put_history_above(rows.into_iter());
        // Komando patch: whatever the hidden rows missed of trimming, `trim_history` makes up.
        self.untrimmed = self.history_size();
        self.untrimmed_hidden = 0;
        self.report_rows_left();
    }

    fn decrease_scroll_limit(&mut self, count: usize) {
        let count = min(count, self.history_size());
        if count != 0 {
            self.raw.shrink_lines(min(count, self.history_size()));
            self.display_offset = min(self.display_offset, self.history_size());
        }
    }

    #[inline]
    pub fn scroll_down<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        // When rotating the entire region, just reset everything.
        if region.end - region.start <= positions {
            for i in (region.start.0..region.end.0).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            return;
        }

        // Which implementation we can use depends on the existence of a scrollback history.
        //
        // Since a scrollback history prevents us from rotating the entire buffer downwards, we
        // instead have to rely on a slower, swap-based implementation.
        if self.max_scroll_limit == 0 {
            // Swap the lines fixed at the bottom to their target positions after rotation.
            //
            // Since we've made sure that the rotation will never rotate away the entire region, we
            // know that the position of the fixed lines before the rotation must already be
            // visible.
            //
            // We need to start from the top, to make sure the fixed lines aren't swapped with each
            // other.
            let screen_lines = self.screen_lines() as i32;
            for i in (region.end.0..screen_lines).map(Line::from) {
                self.raw.swap(i, i - positions as i32);
            }

            // Rotate the entire line buffer downward.
            self.raw.rotate_down(positions);

            // Ensure all new lines are fully cleared.
            for i in (0..positions).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            // Swap the fixed lines at the top back into position.
            for i in (0..region.start.0).map(Line::from) {
                self.raw.swap(i, i + positions);
            }
        } else {
            // Subregion rotation.
            let range = (region.start + positions).0..region.end.0;
            for line in range.rev().map(Line::from) {
                self.raw.swap(line, line - positions);
            }

            let range = region.start.0..(region.start + positions).0;
            for line in range.rev().map(Line::from) {
                self.raw[line].reset(&self.cursor.template);
            }
        }
    }

    /// Komando patch: single-line full-screen scroll for `Term::process_ground`.
    /// Returns `true` when the new bottom row's cells are guaranteed to have default
    /// foreground, background, flags, `' '` and `extra: None`.
    #[inline(always)]
    pub(crate) fn scroll_up_one_fast<D>(&mut self) -> bool
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        if self.display_offset != 0 {
            self.display_offset = min(self.display_offset + 1, self.max_scroll_limit);
        }
        let grew = self.increase_scroll_limit(1);
        self.raw.rotate_up_one();
        self.note_new_history(1);
        let bottom = Line(self.lines as i32 - 1);
        let default_disc = T::default().discriminant();
        let default_bg = self.cursor.template.discriminant() == default_disc;
        if grew {
            // Fresh blank row from `initialize` (skip recycling while scrollback is still
            // filling); still reset if `shrink_lines` left an old row in the spare slot or
            // the cursor template has a non-default background.
            let row = &mut self.raw[bottom];
            let last = row.len() - 1;
            if !default_bg || row.occ != 0 || row[Column(last)].discriminant() != default_disc {
                row.reset(&self.cursor.template);
            }
            return default_bg;
        }
        let recycled_blank = self.raw.recycle(bottom, self.columns);
        self.raw.prefetch_next_recycled();
        if !recycled_blank || !default_bg {
            self.raw[bottom].reset(&self.cursor.template);
        }
        default_bg
    }

    /// Komando patch: single-line full-screen scroll with lazy tail reset for
    /// `Term::process_ground` when `col == 0`.
    ///
    /// Returns `(row_ptr, default_tail, dirty_occ)`: `row_ptr` points to the new bottom row's
    /// cells; cells in `0..dirty_occ` still hold the previous line's contents and will be
    /// overwritten or cleared by the caller before leaving the row or returning from
    /// `process_ground`; cells in `dirty_occ..columns` are guaranteed to be default blank cells
    /// when `default_tail` is `true`.
    #[inline(always)]
    pub(crate) fn scroll_up_one_lazy<D>(&mut self) -> (*mut T, bool, usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        if self.display_offset != 0 {
            self.display_offset = min(self.display_offset + 1, self.max_scroll_limit);
        }
        let grew = self.increase_scroll_limit(1);
        self.raw.rotate_up_one();
        self.note_new_history(1);
        let default_disc = T::default().discriminant();
        let default_bg = self.cursor.template.discriminant() == default_disc;
        if grew {
            let row = self.raw.bottom_row_mut();
            let last = row.len() - 1;
            if default_bg && row[Column(last)].discriminant() == default_disc {
                let dirty = row.occ;
                row.occ = 0;
                return (row.as_mut_slice_and_occ().0.as_mut_ptr(), true, dirty);
            }
            row.reset(&self.cursor.template);
            return (row.as_mut_slice_and_occ().0.as_mut_ptr(), default_bg, 0);
        }
        let recycled_blank = self.raw.recycle_bottom(self.columns);
        self.raw.prefetch_next_recycled();
        let row = self.raw.bottom_row_mut();
        if recycled_blank {
            if !default_bg {
                row.reset(&self.cursor.template);
            }
            return (row.as_mut_slice_and_occ().0.as_mut_ptr(), default_bg, 0);
        }
        if default_bg {
            let last = row.len() - 1;
            if row[Column(last)].discriminant() == default_disc {
                let dirty = row.occ;
                row.occ = 0;
                return (row.as_mut_slice_and_occ().0.as_mut_ptr(), true, dirty);
            }
        }
        row.reset(&self.cursor.template);
        (row.as_mut_slice_and_occ().0.as_mut_ptr(), default_bg, 0)
    }

    /// Move lines at the bottom toward the top.
    ///
    /// This is the performance-sensitive part of scrolling.
    pub fn scroll_up<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        // Fast path for the common single-line full-screen scroll (normal linefeed).
        if positions == 1 && region.start == 0 && region.end.0 == self.lines as i32 {
            if self.display_offset != 0 {
                self.display_offset = min(self.display_offset + 1, self.max_scroll_limit);
            }
            let grew = self.increase_scroll_limit(1);
            self.raw.rotate_up_one();
            self.note_new_history(1);
            let bottom = Line(self.lines as i32 - 1);
            if grew {
                let default_disc = T::default().discriminant();
                let row = &mut self.raw[bottom];
                let last = row.len() - 1;
                if self.cursor.template.discriminant() != default_disc
                    || row.occ != 0
                    || row[Column(last)].discriminant() != default_disc
                {
                    row.reset(&self.cursor.template);
                }
                return;
            }
            // Komando patch: blank row in place of the recycled one, cleared ahead elsewhere.
            let recycled_blank = self.raw.recycle(bottom, self.columns);
            self.raw.prefetch_next_recycled();
            if !recycled_blank || self.cursor.template.discriminant() != T::default().discriminant() {
                self.raw[bottom].reset(&self.cursor.template);
            }
            return;
        }

        // When rotating the entire region with fixed lines at the top, just reset everything.
        if region.end - region.start <= positions && region.start != 0 {
            for i in (region.start.0..region.end.0).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            return;
        }

        // Only rotate the entire history if the active region starts at the top.
        if region.start == 0 {
            // Update display offset when not pinned to active area.
            // Komando patch: only here. Below, no line enters the history, and a view scrolled up
            // moved a line further up for each one, past the oldest line even.
            if self.display_offset != 0 {
                self.display_offset = min(self.display_offset + positions, self.max_scroll_limit);
            }

            // Create scrollback for the new lines.
            self.increase_scroll_limit(positions);

            // Swap the lines fixed at the top to their target positions after rotation.
            //
            // Since we've made sure that the rotation will never rotate away the entire region, we
            // know that the position of the fixed lines before the rotation must already be
            // visible.
            //
            // We need to start from the bottom, to make sure the fixed lines aren't swapped with
            // each other.
            for i in (0..region.start.0).rev().map(Line::from) {
                self.raw.swap(i, i + positions);
            }

            // Rotate the entire line buffer upward.
            self.raw.rotate(-(positions as isize));

            // Swap the fixed lines at the bottom back into position.
            let screen_lines = self.screen_lines() as i32;
            for i in (region.end.0..screen_lines).rev().map(Line::from) {
                self.raw.swap(i, i - positions);
            }

            self.note_new_history(positions);

            // Komando patch: blank rows in place of the recycled ones, cleared ahead elsewhere.
            for i in (region.end.0 - positions as i32..region.end.0).map(Line::from) {
                self.raw.recycle(i, self.columns);
            }

            // Komando patch: start loading the row the next scroll recycles.
            self.raw.prefetch_next_recycled();
        } else {
            // Rotate lines without moving anything into history.
            for i in (region.start.0..region.end.0 - positions as i32).map(Line::from) {
                self.raw.swap(i, i + positions);
            }
        }

        // Ensure all new lines are fully cleared.
        for i in (region.end.0 - positions as i32..region.end.0).map(Line::from) {
            self.raw[i].reset(&self.cursor.template);
        }
    }

    pub fn clear_viewport<D>(&mut self)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        // Determine how many lines to scroll up by.
        let end = Point::new(Line(self.lines as i32 - 1), Column(self.columns()));
        let mut iter = self.iter_from(end);
        while let Some(cell) = iter.prev() {
            if !cell.is_empty() || cell.point.line < 0 {
                break;
            }
        }
        debug_assert!(iter.point.line >= -1);
        let positions = (iter.point.line.0 + 1) as usize;
        let region = Line(0)..Line(self.lines as i32);

        // Clear the viewport.
        self.scroll_up(&region, positions);

        // Reset rotated lines.
        for line in (0..(self.lines - positions)).map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    /// Completely reset the grid state.
    pub fn reset<D>(&mut self)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.clear_history();
        for mut slot in self.hidden.drain(..) {
            self.raw.raw_store().release(&mut slot);
        }

        self.saved_cursor = Cursor::default();
        self.cursor = Cursor::default();
        self.display_offset = 0;

        // Reset all visible lines.
        let range = self.topmost_line().0..(self.screen_lines() as i32);
        for line in range.map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }
}

impl<T> Grid<T> {
    /// Komando patch: the row at `line`, for reading many rows once each. Indexing the grid keeps
    /// the cells it makes of a raw line (see `grid::raw`); this makes them into `scratch`.
    #[inline]
    pub fn read_row<'a>(&'a self, line: Line, scratch: &'a mut Row<T>) -> &'a Row<T> {
        self.raw.read(line, scratch)
    }

    /// Komando patch: the bytes of the row at `line`, if that is all there is of it.
    #[inline]
    pub(crate) fn raw_bytes(&self, line: Line) -> Option<&[u8]> {
        self.raw.raw_bytes(line)
    }

    /// Komando patch: the raw line at `line` and its bytes, if it is one.
    #[inline]
    pub(crate) fn raw_line(&self, line: Line) -> Option<(&RawLine, &[u8])> {
        self.raw.raw_line(line)
    }

    /// Komando patch: whether the row at `line` is kept as plain text and colors, without
    /// hyperlinks or anything else a cell stores apart.
    #[inline]
    pub fn is_raw(&self, line: Line) -> bool {
        self.raw.slot(line).is_raw()
    }

    /// Komando patch: take new rows from `source` while the history grows, or build them all
    /// here with `None`.
    pub fn set_row_source(&mut self, source: Option<Arc<dyn RowSource<T>>>) {
        self.raw.set_row_source(source);
        self.report_rows_left();
    }

    /// Komando patch: tell the row source the width of new rows and the most rows in use.
    fn report_rows_left(&mut self) {
        self.raw.report_rows_left(self.max_scroll_limit + self.lines, self.columns);
    }

    /// Reset a visible region within the grid.
    pub fn reset_region<D, R: RangeBounds<Line>>(&mut self, bounds: R)
    where
        T: ResetDiscriminant<D> + GridCell + Default,
        D: PartialEq,
    {
        let start = match bounds.start_bound() {
            Bound::Included(line) => *line,
            Bound::Excluded(line) => *line + 1,
            Bound::Unbounded => Line(0),
        };

        let end = match bounds.end_bound() {
            Bound::Included(line) => *line + 1,
            Bound::Excluded(line) => *line,
            Bound::Unbounded => Line(self.screen_lines() as i32),
        };

        debug_assert!(start < self.screen_lines() as i32);
        debug_assert!(end <= self.screen_lines() as i32);

        for line in (start.0..end.0).map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    #[inline]
    pub fn clear_history(&mut self) {
        // Explicitly purge all lines from history.
        self.raw.shrink_lines(self.history_size());
        self.untrimmed = 0;

        // Reset display offset.
        self.display_offset = 0;
    }

    /// This is used only for initializing after loading ref-tests.
    #[inline]
    pub fn initialize_all(&mut self)
    where
        T: GridCell + Default,
    {
        // Remove all cached lines to clear them of any content.
        self.truncate();

        // Initialize everything with empty new lines.
        self.raw.initialize(self.max_scroll_limit - self.history_size(), self.columns);
    }

    /// This is used only for truncating before saving ref-tests.
    #[inline]
    pub fn truncate(&mut self) {
        self.raw.truncate();
        // Komando patch: raw lines aren't saved as such.
        self.raw.store_rows();
    }

    /// Komando patch: check that no raw line's bytes are lost or kept for nothing.
    #[cfg(test)]
    pub(crate) fn assert_raw_counts(&self) {
        self.raw.assert_raw_counts(self.hidden.iter());
    }

    /// Komando patch: the memory the hidden rows' cells take, in cells, and how many are raw lines.
    #[cfg(test)]
    pub(crate) fn hidden_cells(&self) -> (usize, usize) {
        let cells = self.hidden.iter().filter_map(Slot::stored).map(Row::capacity).sum();
        (cells, self.hidden.iter().filter(|slot| slot.is_raw()).count())
    }

    /// Iterate over all cells in the grid starting at a specific point.
    #[inline]
    pub fn iter_from(&self, point: Point) -> GridIterator<'_, T> {
        let end = Point::new(self.bottommost_line(), self.last_column());
        GridIterator { grid: self, point, end }
    }

    /// Iterate over all visible cells.
    ///
    /// This is slightly more optimized than calling `Grid::iter_from` in combination with
    /// `Iterator::take_while`.
    #[inline]
    pub fn display_iter(&self) -> GridIterator<'_, T> {
        let last_column = self.last_column();
        let start = Point::new(Line(-(self.display_offset() as i32) - 1), last_column);
        let end_line = min(start.line + self.screen_lines(), self.bottommost_line());
        let end = Point::new(end_line, last_column);

        GridIterator { grid: self, point: start, end }
    }

    #[inline]
    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    #[inline]
    pub fn cursor_cell(&mut self) -> &mut T
    where
        T: GridCell + Default,
    {
        let point = self.cursor.point;
        &mut self[point.line][point.column]
    }
}

impl<T: GridCell + PartialEq> PartialEq for Grid<T> {
    fn eq(&self, other: &Self) -> bool {
        // Compare struct fields and check result of grid comparison.
        self.raw.eq(&other.raw)
            && self.columns.eq(&other.columns)
            && self.lines.eq(&other.lines)
            && self.display_offset.eq(&other.display_offset)
    }
}

impl<T> Index<Line> for Grid<T> {
    type Output = Row<T>;

    #[inline]
    fn index(&self, index: Line) -> &Row<T> {
        &self.raw[index]
    }
}

impl<T> IndexMut<Line> for Grid<T> {
    #[inline]
    fn index_mut(&mut self, index: Line) -> &mut Row<T> {
        &mut self.raw[index]
    }
}

impl<T: GridCell> Index<Point> for Grid<T> {
    type Output = T;

    #[inline]
    fn index(&self, point: Point) -> &T {
        &self[point.line][point.column]
    }
}

impl<T: GridCell + Default> IndexMut<Point> for Grid<T> {
    #[inline]
    fn index_mut(&mut self, point: Point) -> &mut T {
        &mut self[point.line][point.column]
    }
}

/// Grid dimensions.
pub trait Dimensions {
    /// Total number of lines in the buffer, this includes scrollback and visible lines.
    fn total_lines(&self) -> usize;

    /// Height of the viewport in lines.
    fn screen_lines(&self) -> usize;

    /// Width of the terminal in columns.
    fn columns(&self) -> usize;

    /// Index for the last column.
    #[inline]
    fn last_column(&self) -> Column {
        Column(self.columns() - 1)
    }

    /// Line farthest up in the grid history.
    #[inline]
    fn topmost_line(&self) -> Line {
        Line(-(self.history_size() as i32))
    }

    /// Line farthest down in the grid history.
    #[inline]
    fn bottommost_line(&self) -> Line {
        Line(self.screen_lines() as i32 - 1)
    }

    /// Number of invisible lines part of the scrollback history.
    #[inline]
    fn history_size(&self) -> usize {
        self.total_lines().saturating_sub(self.screen_lines())
    }
}

impl<G> Dimensions for Grid<G> {
    #[inline]
    fn total_lines(&self) -> usize {
        self.raw.len()
    }

    #[inline]
    fn screen_lines(&self) -> usize {
        self.lines
    }

    #[inline]
    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
impl Dimensions for (usize, usize) {
    fn total_lines(&self) -> usize {
        self.0
    }

    fn screen_lines(&self) -> usize {
        self.0
    }

    fn columns(&self) -> usize {
        self.1
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Indexed<T> {
    pub point: Point,
    pub cell: T,
}

impl<T> Deref for Indexed<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        &self.cell
    }
}

/// Grid cell iterator.
pub struct GridIterator<'a, T> {
    /// Immutable grid reference.
    grid: &'a Grid<T>,

    /// Current position of the iterator within the grid.
    point: Point,

    /// Last cell included in the iterator.
    end: Point,
}

impl<'a, T: GridCell> GridIterator<'a, T> {
    /// Current iterator position.
    pub fn point(&self) -> Point {
        self.point
    }

    /// Cell at the current iterator position.
    pub fn cell(&self) -> &'a T {
        &self.grid[self.point]
    }
}

impl<'a, T: GridCell> Iterator for GridIterator<'a, T> {
    type Item = Indexed<&'a T>;

    fn next(&mut self) -> Option<Self::Item> {
        // Stop once we've reached the end of the grid.
        if self.point >= self.end {
            return None;
        }

        match self.point {
            Point { column, .. } if column >= self.grid.last_column() => {
                self.point.column = Column(0);
                self.point.line += 1;
            },
            _ => self.point.column += Column(1),
        }

        Some(Indexed { cell: &self.grid[self.point], point: self.point })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.point >= self.end {
            return (0, Some(0));
        }

        let size = if self.point.line == self.end.line {
            (self.end.column - self.point.column).0
        } else {
            let cols_on_first_line = self.grid.columns.saturating_sub(self.point.column.0 + 1);
            let middle_lines = (self.end.line - self.point.line).0 as usize - 1;
            let cols_on_last_line = self.end.column + 1;

            cols_on_first_line + middle_lines * self.grid.columns + cols_on_last_line.0
        };

        (size, Some(size))
    }
}

/// Bidirectional iterator.
pub trait BidirectionalIterator: Iterator {
    fn prev(&mut self) -> Option<Self::Item>;
}

impl<T: GridCell> BidirectionalIterator for GridIterator<'_, T> {
    fn prev(&mut self) -> Option<Self::Item> {
        let topmost_line = self.grid.topmost_line();
        let last_column = self.grid.last_column();

        // Stop once we've reached the end of the grid.
        if self.point <= Point::new(topmost_line, Column(0)) {
            return None;
        }

        match self.point {
            Point { column: Column(0), .. } => {
                self.point.column = last_column;
                self.point.line -= 1;
            },
            _ => self.point.column -= Column(1),
        }

        Some(Indexed { cell: &self.grid[self.point], point: self.point })
    }
}
