use std::cmp::max;
use std::mem;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::raw::{RawLine, RawStore, Slot};
use super::{Row, RowSource};
use crate::index::Line;

/// Maximum number of buffered lines outside of the grid for performance optimization.
const MAX_CACHE_SIZE: usize = 1_000;

/// Komando patch: the fewest rows added when the history grows, and the spare ones left once
/// output pauses (see `Storage::drop_spare_rows`).
const MIN_CACHE_SIZE: usize = 64;

/// A ring buffer for optimizing indexing and rotation.
///
/// The [`Storage::rotate`] and [`Storage::rotate_down`] functions are fast modular additions on
/// the internal [`zero`] field. As compared with [`slice::rotate_left`] which must rearrange items
/// in memory.
///
/// As a consequence, both [`Index`] and [`IndexMut`] are reimplemented for this type to account
/// for the zeroth element not always being at the start of the allocation.
///
/// Because certain [`Vec`] operations are no longer valid on this type, no [`Deref`]
/// implementation is provided. Anything from [`Vec`] that should be exposed must be done so
/// manually.
///
/// [`slice::rotate_left`]: https://doc.rust-lang.org/std/primitive.slice.html#method.rotate_left
/// [`Deref`]: std::ops::Deref
/// [`zero`]: #structfield.zero
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Storage<T> {
    /// Komando patch: slots, which hold a row or a raw line (see `grid::raw`).
    inner: Vec<Slot<T>>,

    /// Starting point for the storage of rows.
    ///
    /// This value represents the starting line offset within the ring buffer. The value of this
    /// offset may be larger than the `len` itself, and will wrap around to the start to form the
    /// ring buffer. It represents the bottommost line of the terminal.
    zero: usize,

    /// Number of visible lines.
    visible_lines: usize,

    /// Total number of lines currently active in the terminal (scrollback + visible)
    ///
    /// Shrinking this length allows reducing the number of lines in the scrollback buffer without
    /// having to truncate the raw `inner` buffer.
    /// As long as `len` is bigger than `inner`, it is also possible to grow the scrollback buffer
    /// without any additional insertions.
    len: usize,

    /// Komando patch: where new rows come from, if not built here, and the most rows in use.
    #[cfg_attr(feature = "serde", serde(skip))]
    row_source: Option<(Arc<dyn RowSource<T>>, usize)>,

    /// Komando patch: blank rows to swap in for recycled ones, and the recycled rows to hand
    /// back (see `Storage::recycle`).
    #[cfg_attr(feature = "serde", serde(skip))]
    recycled: Recycled<T>,

    /// Komando patch: the bytes of the raw lines.
    #[cfg_attr(feature = "serde", serde(skip))]
    raw: RawStore<T>,
}

/// Komando patch: see `Storage::recycle`.
#[derive(Clone, Debug)]
pub(crate) struct Recycled<T> {
    fresh: Vec<Row<T>>,
    used: Vec<Row<T>>,
    /// Lines to skip calling `exchange` after the row source had no fresh rows ready.
    backoff: u16,
}

impl<T> Default for Recycled<T> {
    fn default() -> Self {
        Self { fresh: Vec::new(), used: Vec::new(), backoff: 0 }
    }
}

impl<T: super::GridCell + PartialEq> PartialEq for Storage<T> {
    fn eq(&self, other: &Self) -> bool {
        // Both storage buffers need to be truncated and zeroed.
        assert_eq!(self.zero, 0);
        assert_eq!(other.zero, 0);

        self.len == other.len
            && self.inner.len() == other.inner.len()
            && self
                .inner
                .iter()
                .zip(&other.inner)
                .all(|(a, b)| self.raw.row(a) == other.raw.row(b))
    }
}

/// Komando patch: rings smaller than this stay in the CPU's caches; their recycled rows are
/// cleared in place.
const RECYCLE_MIN_ROWS: usize = 4096;

impl<T> Storage<T> {
    #[inline]
    pub fn with_capacity(visible_lines: usize, columns: usize) -> Storage<T>
    where
        T: Default,
    {
        // Initialize visible lines; the scrollback buffer is initialized dynamically.
        let mut inner = Vec::with_capacity(visible_lines);
        inner.resize_with(visible_lines, || Row::new(columns).into());

        Storage {
            inner,
            zero: 0,
            visible_lines,
            len: visible_lines,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        }
    }

    /// Increase the number of lines in the buffer.
    #[inline]
    pub fn grow_visible_lines(&mut self, next: usize)
    where
        T: Default,
    {
        // Number of lines the buffer needs to grow.
        let additional_lines = next - self.visible_lines;

        // Komando patch: just those. A screen that got taller says nothing of more to come, and
        // the alternate screen has no history to use spare rows for.
        let columns = self[Line(0)].len();
        self.grow(additional_lines, columns, 0);

        // Update visible lines.
        self.visible_lines = next;
    }

    /// Decrease the number of lines in the buffer.
    #[inline]
    pub fn shrink_visible_lines(&mut self, next: usize) {
        // Shrink the size without removing any lines.
        let shrinkage = self.visible_lines - next;
        self.shrink_lines(shrinkage);

        // Update visible lines.
        self.visible_lines = next;
    }

    /// Shrink the number of lines in the buffer.
    #[inline]
    pub fn shrink_lines(&mut self, shrinkage: usize) {
        self.len -= shrinkage;

        // Free memory.
        if self.inner.len() > self.len + MAX_CACHE_SIZE {
            self.truncate();
        }
    }

    /// Truncate the invisible elements from the raw buffer.
    #[inline]
    pub fn truncate(&mut self) {
        self.truncate_to(self.len);
    }

    /// Komando patch: keep `rows` rows, of which at least those in use.
    fn truncate_to(&mut self, rows: usize) {
        self.rezero();

        for slot in &mut self.inner[rows..] {
            self.raw.release(slot);
        }
        self.inner.truncate(rows);
    }

    /// Komando patch: give back the memory of the blank rows held ready for more output, but for a
    /// few: up to `MAX_CACHE_SIZE` rows of 4 KB (at 177 columns) in every terminal.
    pub(crate) fn drop_spare_rows(&mut self) {
        if self.inner.len() > self.len + 2 * MIN_CACHE_SIZE {
            self.truncate_to(self.len + MIN_CACHE_SIZE);
        }
        self.recycled = Recycled::default();
    }

    /// Komando patch: make the cells of every raw line.
    pub fn store_rows(&mut self) {
        for slot in &mut self.inner {
            self.raw.row_mut(slot);
        }
    }

    /// Komando patch: take every history row out of the buffer, oldest first. The spare rows for
    /// new history stay, as in `shrink_lines`: a program that clears the screen to redraw it
    /// would have them all built again for every frame.
    pub(crate) fn take_history(&mut self) -> Vec<Slot<T>> {
        if self.inner.len() > self.len + MAX_CACHE_SIZE {
            self.truncate();
        } else {
            self.rezero();
        }
        let mut rows: Vec<_> = self.inner.drain(self.visible_lines..self.len).collect();
        self.len = self.visible_lines;
        rows.reverse();
        rows
    }

    /// Komando patch: put `rows` (oldest first) back above the oldest history row. Raw lines
    /// among them must be of this storage.
    pub(crate) fn put_history_above(&mut self, rows: impl DoubleEndedIterator<Item = Slot<T>>) {
        self.truncate();
        self.inner.extend(rows.rev());
        self.len = self.inner.len();
    }

    /// Dynamically grow the storage buffer at runtime.
    #[inline]
    pub fn initialize(&mut self, additional_rows: usize, columns: usize)
    where
        T: Default,
    {
        // Komando patch: twice as many rows each time up to `MAX_CACHE_SIZE`, rather than that many at
        // once: most terminals never fill them.
        self.grow(additional_rows, columns, self.inner.len().clamp(MIN_CACHE_SIZE, MAX_CACHE_SIZE));
    }

    /// Komando patch: use `additional_rows` more rows. If they aren't there, add them, at least
    /// `at_least`.
    fn grow(&mut self, additional_rows: usize, columns: usize, at_least: usize)
    where
        T: Default,
    {
        if self.len + additional_rows > self.inner.len() {
            let added = max(additional_rows, at_least);
            self.insert_slots(added, |storage, realloc_size| {
                // Komando patch: rows from the row source first, as far as it has them ready.
                if storage.row_source.is_some() {
                    storage.take_rows(realloc_size, columns);
                }
                storage.inner.resize_with(realloc_size, || Row::new(columns).into());
            });
        }

        self.len += additional_rows;
    }

    /// Komando patch: `initialize` for rows that raw lines replace at once: the new ones store no
    /// cells. `max_rows` is the most rows the buffer will ever hold.
    fn initialize_unstored(&mut self, additional_rows: usize, columns: usize, max_rows: usize) {
        let old_len = self.inner.len();
        if self.len + additional_rows > old_len {
            // Growing by half keeps the moves of `insert_slots` few. The slots are small.
            let wanted = max(MAX_CACHE_SIZE, old_len / 2).min(max_rows.saturating_sub(old_len));
            let added = max(self.len + additional_rows - old_len, wanted);
            self.insert_slots(added, |storage, realloc_size| {
                storage.inner.resize_with(realloc_size, || Row::without_cells(columns).into());
            });
            // The row source needs to hold fewer rows ready, or none any more.
            self.report_rows_left(max_rows, columns);
        }

        self.len += additional_rows;
    }

    /// Komando patch: add `added` slots above the topmost line. `extend` appends them to `inner`,
    /// up to the length it's given.
    fn insert_slots(&mut self, added: usize, extend: impl FnOnce(&mut Self, usize)) {
        let old_len = self.inner.len();
        // Komando patch: on large rings where the tail (`old_len - zero`) is shorter than
        // `zero` (normal scrollback growth), insert the new rows right before `self.zero`
        // by rotating only `self.inner[self.zero..]` (`O(N)` total across growth instead
        // of `O(N^2)` from rezeroing the whole ring every `MAX_CACHE_SIZE` lines).
        let rotate_tail =
            self.zero > 0 && old_len >= MAX_CACHE_SIZE && old_len - self.zero <= self.zero;
        if !rotate_tail {
            self.rezero();
        }

        extend(self, old_len + added);
        if rotate_tail {
            self.inner[self.zero..].rotate_right(added);
            self.zero += added;
        }
    }

    /// Komando patch: take new rows from `source`, or build them all here with `None`.
    pub fn set_row_source(&mut self, source: Option<Arc<dyn RowSource<T>>>) {
        self.row_source = source.map(|source| (source, usize::MAX));
    }

    /// Komando patch: tell the row source the width of new rows, and how many more it may be
    /// asked for with at most `max_rows` rows in use.
    pub(crate) fn report_rows_left(&mut self, max_rows: usize, columns: usize) {
        if let Some((source, max)) = &mut self.row_source {
            *max = max_rows;
            source.take_rows(columns, 0, max_rows.saturating_sub(self.inner.len()), &mut Vec::new());
        }
    }

    /// Komando patch: add up to `realloc_size` rows from the row source.
    #[cold]
    #[inline(never)]
    fn take_rows(&mut self, realloc_size: usize, columns: usize) {
        let Some((source, max_rows)) = &self.row_source else { return };
        let wanted = realloc_size - self.inner.len();
        let rows_left = max_rows.saturating_sub(realloc_size);
        let mut taken = Vec::new();
        source.take_rows(columns, wanted, rows_left, &mut taken);
        // Never more rows than asked for, and none of another width.
        if taken.len() <= wanted && taken.iter().all(|row| row.len() == columns) {
            self.inner.extend(taken.into_iter().map(Slot::from));
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Swap two lines.
    pub fn swap(&mut self, a: Line, b: Line) {
        let a = self.compute_index(a);
        let b = self.compute_index(b);
        self.inner.swap(a, b);
    }

    /// Rotate the grid, moving all lines up/down in history.
    #[inline]
    pub fn rotate(&mut self, count: isize) {
        debug_assert!(count.unsigned_abs() <= self.inner.len());

        let len = self.inner.len();
        let mut zero = self.zero as isize + count;
        if zero < 0 {
            zero += len as isize;
        } else if zero as usize >= len {
            zero -= len as isize;
        }
        self.zero = zero as usize;
    }

    /// Komando patch: rotate the grid up by one line without integer division. The new bottom
    /// line must be cleared: if it was a raw line, it's a blank row that stores no cells now.
    #[inline]
    pub(crate) fn rotate_up_one(&mut self) {
        let len = self.inner.len();
        self.zero = if self.zero == 0 { len - 1 } else { self.zero - 1 };
        let slot = &mut self.inner[self.zero];
        if slot.is_raw() {
            let columns = self.raw.columns();
            self.raw.blank(slot, columns);
        }
    }

    /// Komando patch: what printing `lines`, whose bytes are in `bytes`, on the blank bottom line
    /// and scrolling up by one after each leaves. The history grows by `grow` lines, and the
    /// buffer never holds more than `max_rows`.
    pub(crate) fn push_raw(
        &mut self,
        lines: &[RawLine],
        bytes: &[u8],
        columns: usize,
        (grow, max_rows): (usize, usize),
    ) {
        if grow != 0 {
            self.initialize_unstored(grow, columns, max_rows);
        }
        self.raw.set_columns(columns);
        // The rest would scroll out again right here.
        let lines = &lines[lines.len().saturating_sub(self.len - 1)..];
        if let (Some(first), Some(last)) = (lines.first(), lines.last()) {
            let start = first.offset as usize;
            let end = last.offset as usize + last.len as usize;
            let (slab, base) = self.raw.store(&bytes[start..end], lines.len());
            let top = self.inner.len() - 1;
            for line in lines {
                let line = RawLine { offset: line.offset - first.offset + base, ..*line };
                self.raw.put(&mut self.inner[self.zero], line, slab);
                self.zero = if self.zero == 0 { top } else { self.zero - 1 };
            }
        }
        self.raw.blank(&mut self.inner[self.zero], columns);
    }

    /// Komando patch: the row at `line`, made into `scratch` if it is a raw line whose cells
    /// weren't made yet, rather than kept in the grid.
    #[inline]
    pub(crate) fn read<'a>(&'a self, line: Line, scratch: &'a mut Row<T>) -> &'a Row<T> {
        let slot = self.slot(line);
        match slot.stored() {
            Some(row) => row,
            None => {
                self.raw.decode(slot, scratch);
                scratch
            },
        }
    }

    /// Komando patch: the slot at `line`.
    #[inline]
    pub(crate) fn slot(&self, line: Line) -> &Slot<T> {
        &self.inner[self.compute_index(line)]
    }

    /// Komando patch: the bytes of the raw line at `line`, unless its cells were made.
    #[inline]
    pub(crate) fn raw_bytes(&self, line: Line) -> Option<&[u8]> {
        let slot = self.slot(line);
        slot.stored().is_none().then(|| self.raw.bytes(slot.raw().expect("no row, so a raw line")))
    }

    /// Komando patch: the raw line at `line` and its bytes, whether or not its cells
    /// were already decoded (any mutation releases the raw line first). None for a row that wrapped
    /// before the alternate screen got wider: whether it still does depends on its last cell.
    #[inline]
    pub(crate) fn raw_line(&self, line: Line) -> Option<(&RawLine, &[u8])> {
        let raw = self.slot(line).raw()?;
        let settled = !raw.wraps || raw.cols as usize == self.raw.columns();
        settled.then(|| (raw, self.raw.bytes(raw)))
    }

    /// Komando patch: keep the row at `line` as bytes, if it can be (see `RawStore::pack`).
    #[inline]
    pub(crate) fn pack(&mut self, line: Line, columns: usize) -> bool {
        let index = self.compute_index(line);
        self.raw.pack(&mut self.inner[index], columns)
    }

    pub(crate) fn raw_store(&mut self) -> &mut RawStore<T> {
        &mut self.raw
    }

    /// Komando patch: check the raw lines' slabs, with `hidden` the slots kept outside.
    #[cfg(test)]
    pub(crate) fn assert_raw_counts<'a>(&'a self, hidden: impl Iterator<Item = &'a Slot<T>>) {
        self.raw.assert_counts(self.inner.iter().chain(hidden));
    }

    /// Komando patch: prefetch the row the next `rotate(-1)` brings to the bottom of the
    /// screen (see `Row::prefetch`). Not worth it while all rows fit in the CPU's caches
    /// (a small Scrollback): there it would only cost the instructions. While blank rows are
    /// swapped in for recycled ones (`recycle`), the next blank row's leading cells are loaded
    /// instead.
    #[inline]
    pub fn prefetch_next_recycled(&self) {
        let len = self.inner.len();
        if len >= RECYCLE_MIN_ROWS {
            if let Some(fresh) = self.recycled.fresh.last() {
                fresh.prefetch_write();
            } else {
                let prev = if self.zero == 0 { len - 1 } else { self.zero - 1 };
                if let Some(row) = self.inner[prev].stored() {
                    row.prefetch();
                }
            }
        }
    }

    /// Komando patch: swap the row at `line`, just recycled from the top of a full history and
    /// about to be cleared, for a blank one from the row source, which clears the recycled rows
    /// on a thread of its own. Returns `true` when a blank row was swapped in.
    #[inline]
    pub(crate) fn recycle(&mut self, line: Line, columns: usize) -> bool {
        if self.inner.len() >= RECYCLE_MIN_ROWS && self.row_source.is_some() {
            let index = self.compute_index(line);
            self.recycle_index(index, columns)
        } else {
            false
        }
    }

    /// Komando patch: fast-path inlined pop+swap for a pre-computed ring `index`; only
    /// falls back to the cold exchange path when `fresh` is empty or the width changed.
    #[inline(always)]
    pub(crate) fn recycle_index(&mut self, index: usize, columns: usize) -> bool {
        if self.inner.len() >= RECYCLE_MIN_ROWS && self.row_source.is_some() {
            if let Some(mut row) = self.recycled.fresh.pop() {
                if row.len() == columns {
                    mem::swap(self.raw.row_mut(&mut self.inner[index]), &mut row);
                    self.recycled.used.push(row);
                    return true;
                }
                self.recycled.fresh.push(row);
            }
            self.swap_recycled_slow(index, columns)
        } else {
            false
        }
    }

    /// Komando patch: direct access to the bottom visible row (`Line(visible_lines - 1)` is
    /// always at `self.zero`).
    #[inline(always)]
    pub(crate) fn bottom_row_mut(&mut self) -> &mut Row<T> {
        self.raw.row_mut(&mut self.inner[self.zero])
    }

    /// Komando patch: recycle the bottom visible row (`self.zero`) without `compute_index`.
    #[inline(always)]
    pub(crate) fn recycle_bottom(&mut self, columns: usize) -> bool {
        self.recycle_index(self.zero, columns)
    }

    /// Komando patch: cold path of `recycle_index` when `fresh` needs refilling from the pool.
    #[cold]
    #[inline(never)]
    fn swap_recycled_slow(&mut self, index: usize, columns: usize) -> bool {
        if self.recycled.backoff > 0 {
            self.recycled.backoff -= 1;
            return false;
        }
        self.exchange(columns);
        let Some(mut row) = self.recycled.fresh.pop() else {
            self.recycled.backoff = 64;
            return false;
        };
        mem::swap(self.raw.row_mut(&mut self.inner[index]), &mut row);
        self.recycled.used.push(row);
        true
    }

    /// Komando patch: hand the recycled rows to the row source for blank ones.
    #[cold]
    #[inline(never)]
    fn exchange(&mut self, columns: usize) {
        let Some((source, _)) = &self.row_source else { return };
        let Recycled { fresh, used, .. } = &mut self.recycled;
        used.append(fresh);
        source.exchange(columns, used, fresh);
        // A source that keeps the rows it was given would have them pile up here.
        used.clear();
        if fresh.iter().any(|row| row.len() != columns) {
            fresh.clear();
        }
    }

    /// Rotate all existing lines down in history.
    ///
    /// This is a faster, specialized version of [`rotate_left`].
    ///
    /// [`rotate_left`]: https://doc.rust-lang.org/std/vec/struct.Vec.html#method.rotate_left
    #[inline]
    pub fn rotate_down(&mut self, count: usize) {
        self.zero = (self.zero + count) % self.inner.len();
    }

    /// Update the raw storage buffer.
    #[inline]
    pub(crate) fn replace_inner(&mut self, vec: Vec<Slot<T>>) {
        self.len = vec.len();
        self.inner = vec;
        self.zero = 0;
    }

    /// Remove all rows from storage.
    #[inline]
    pub(crate) fn take_all(&mut self) -> Vec<Slot<T>> {
        self.truncate();

        let mut buffer = Vec::new();

        mem::swap(&mut buffer, &mut self.inner);
        self.len = 0;

        buffer
    }

    /// Compute actual index in underlying storage given the requested index.
    #[inline]
    fn compute_index(&self, requested: Line) -> usize {
        debug_assert!(requested.0 < self.visible_lines as i32);

        let positive = -(requested - self.visible_lines).0 as usize - 1;

        debug_assert!(positive < self.len);

        let zeroed = self.zero + positive;

        // Use if/else instead of remainder here to improve performance.
        //
        // Requires `zeroed` to be smaller than `self.inner.len() * 2`,
        // but both `self.zero` and `requested` are always smaller than `self.inner.len()`.
        if zeroed >= self.inner.len() { zeroed - self.inner.len() } else { zeroed }
    }

    /// Rotate the ringbuffer to reset `self.zero` back to index `0`.
    #[inline]
    fn rezero(&mut self) {
        if self.zero == 0 {
            return;
        }

        self.inner.rotate_left(self.zero);
        self.zero = 0;
    }
}

impl<T> Index<Line> for Storage<T> {
    type Output = Row<T>;

    #[inline]
    fn index(&self, index: Line) -> &Self::Output {
        let index = self.compute_index(index);
        self.raw.row(&self.inner[index])
    }
}

impl<T> IndexMut<Line> for Storage<T> {
    #[inline]
    fn index_mut(&mut self, index: Line) -> &mut Self::Output {
        let index = self.compute_index(index);
        self.raw.row_mut(&mut self.inner[index])
    }
}

#[cfg(test)]
mod tests {
    use crate::grid::GridCell;
    use crate::grid::raw::{RawStore, Slot};
    use crate::grid::row::Row;
    use crate::grid::storage::{MIN_CACHE_SIZE, Recycled, Storage};
    use crate::index::{Column, Line};
    use crate::term::cell::Flags;

    impl GridCell for char {
        fn is_empty(&self) -> bool {
            *self == ' ' || *self == '\t'
        }

        fn blank() -> &'static Self {
            &'\0'
        }

        fn reset(&mut self, template: &Self) {
            *self = *template;
        }

        fn flags(&self) -> &Flags {
            unimplemented!();
        }

        fn flags_mut(&mut self) -> &mut Flags {
            unimplemented!();
        }
    }

    #[test]
    fn with_capacity() {
        let storage = Storage::<char>::with_capacity(3, 1);

        assert_eq!(storage.inner.len(), 3);
        assert_eq!(storage.len, 3);
        assert_eq!(storage.zero, 0);
        assert_eq!(storage.visible_lines, 3);
    }

    #[test]
    fn indexing() {
        let mut storage = Storage::<char>::with_capacity(3, 1);

        storage[Line(0)][Column(0)] = '0';
        storage[Line(1)][Column(0)] = '1';
        storage[Line(2)][Column(0)] = '2';

        storage.zero += 1;

        assert_eq!(storage[Line(0)][Column(0)], '2');
        assert_eq!(storage[Line(1)][Column(0)], '0');
        assert_eq!(storage[Line(2)][Column(0)], '1');
    }

    #[test]
    #[should_panic]
    #[cfg(debug_assertions)]
    fn indexing_above_inner_len() {
        let storage = Storage::<char>::with_capacity(1, 1);
        let _ = &storage[Line(-1)];
    }

    #[test]
    fn rotate() {
        let mut storage = Storage::<char>::with_capacity(3, 1);
        storage.rotate(2);
        assert_eq!(storage.zero, 2);
        storage.shrink_lines(2);
        assert_eq!(storage.len, 1);
        assert_eq!(storage.inner.len(), 3);
        assert_eq!(storage.zero, 2);
    }

    /// Grow the buffer one line at the end of the buffer.
    ///
    /// Before:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: -
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: -
    ///   3: \0
    #[test]
    fn grow_after_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('-')],
            zero: 0,
            visible_lines: 3,
            len: 3,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Grow buffer.
        storage.grow_visible_lines(4);

        // Make sure the result is correct.
        let mut expected = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('-')],
            zero: 0,
            visible_lines: 4,
            len: 4,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        expected.inner.push(filled_row('\0'));

        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Grow the buffer one line at the start of the buffer.
    ///
    /// Before:
    ///   0: -
    ///   1: 0 <- Zero
    ///   2: 1
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: -
    ///   3: \0
    #[test]
    fn grow_before_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('-'), filled_row('0'), filled_row('1')],
            zero: 1,
            visible_lines: 3,
            len: 3,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Grow buffer.
        storage.grow_visible_lines(4);

        // Make sure the result is correct.
        let mut expected = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('-')],
            zero: 0,
            visible_lines: 4,
            len: 4,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        expected.inner.push(filled_row('\0'));

        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Shrink the buffer one line at the start of the buffer.
    ///
    /// Before:
    ///   0: 2
    ///   1: 0 <- Zero
    ///   2: 1
    /// After:
    ///   0: 2 <- Hidden
    ///   0: 0 <- Zero
    ///   1: 1
    #[test]
    fn shrink_before_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('2'), filled_row('0'), filled_row('1')],
            zero: 1,
            visible_lines: 3,
            len: 3,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Shrink buffer.
        storage.shrink_visible_lines(2);

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('2'), filled_row('0'), filled_row('1')],
            zero: 1,
            visible_lines: 2,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Shrink the buffer one line at the end of the buffer.
    ///
    /// Before:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: 2
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: 2 <- Hidden
    #[test]
    fn shrink_after_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('2')],
            zero: 0,
            visible_lines: 3,
            len: 3,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Shrink buffer.
        storage.shrink_visible_lines(2);

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('2')],
            zero: 0,
            visible_lines: 2,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Shrink the buffer at the start and end of the buffer.
    ///
    /// Before:
    ///   0: 4
    ///   1: 5
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2
    ///   5: 3
    /// After:
    ///   0: 4 <- Hidden
    ///   1: 5 <- Hidden
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2 <- Hidden
    ///   5: 3 <- Hidden
    #[test]
    fn shrink_before_and_after_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 6,
            len: 6,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Shrink buffer.
        storage.shrink_visible_lines(2);

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 2,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Check that when truncating all hidden lines are removed from the raw buffer.
    ///
    /// Before:
    ///   0: 4 <- Hidden
    ///   1: 5 <- Hidden
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2 <- Hidden
    ///   5: 3 <- Hidden
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    #[test]
    fn truncate_invisible_lines() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 1,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Truncate buffer.
        storage.truncate();

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('0'), filled_row('1')],
            zero: 0,
            visible_lines: 1,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Truncate buffer only at the beginning.
    ///
    /// Before:
    ///   0: 1
    ///   1: 2 <- Hidden
    ///   2: 0 <- Zero
    /// After:
    ///   0: 1
    ///   0: 0 <- Zero
    #[test]
    fn truncate_invisible_lines_beginning() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('1'), filled_row('2'), filled_row('0')],
            zero: 2,
            visible_lines: 1,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Truncate buffer.
        storage.truncate();

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('0'), filled_row('1')],
            zero: 0,
            visible_lines: 1,
            len: 2,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(rows(&storage), rows(&expected));
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// First shrink the buffer and then grow it again.
    ///
    /// Before:
    ///   0: 4
    ///   1: 5
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2
    ///   5: 3
    /// After Shrinking:
    ///   0: 4 <- Hidden
    ///   1: 5 <- Hidden
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2
    ///   5: 3 <- Hidden
    /// After Growing:
    ///   0: 4
    ///   1: 5
    ///   2: -
    ///   3: 0 <- Zero
    ///   4: 1
    ///   5: 2
    ///   6: 3
    #[test]
    fn shrink_then_grow() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 6,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Shrink buffer.
        storage.shrink_lines(3);

        // Make sure the result after shrinking is correct.
        let shrinking_expected = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 3,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };
        assert_eq!(rows(&storage), rows(&shrinking_expected));
        assert_eq!(storage.zero, shrinking_expected.zero);
        assert_eq!(storage.len, shrinking_expected.len);

        // Grow buffer.
        storage.initialize(1, 1);

        // Make sure the previously freed elements are reused.
        let growing_expected = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 4,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        assert_eq!(rows(&storage), rows(&growing_expected));
        assert_eq!(storage.zero, growing_expected.zero);
        assert_eq!(storage.len, growing_expected.len);
    }

    #[test]
    fn initialize() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 6,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        // Initialize additional lines.
        let init_size = 3;
        storage.initialize(init_size, 1);

        // Generate expected grid.
        let mut expected_inner = vec![
            filled_row('0'),
            filled_row('1'),
            filled_row('2'),
            filled_row('3'),
            filled_row('4'),
            filled_row('5'),
        ];
        let expected_init_size = std::cmp::max(init_size, MIN_CACHE_SIZE);
        expected_inner.append(&mut vec![filled_row('\0'); expected_init_size]);
        let expected_storage =
            Storage { inner: expected_inner, zero: 0, visible_lines: 0, len: 9, row_source: None, recycled: Recycled::default(), raw: RawStore::default() };

        assert_eq!(storage.len, expected_storage.len);
        assert_eq!(storage.zero, expected_storage.zero);
        assert_eq!(rows(&storage), rows(&expected_storage));
    }

    #[test]
    fn rotate_wrap_zero() {
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('-'), filled_row('-'), filled_row('-')],
            zero: 2,
            visible_lines: 0,
            len: 3,
            row_source: None,
            recycled: Recycled::default(),
            raw: RawStore::default(),
        };

        storage.rotate(2);

        assert!(storage.zero < storage.inner.len());
    }

    fn filled_row(content: char) -> Slot<char> {
        let mut row = Row::new(1);
        row[Column(0)] = content;
        row.into()
    }

    fn rows(storage: &Storage<char>) -> Vec<&Row<char>> {
        storage.inner.iter().map(|slot| storage.raw.row(slot)).collect()
    }
}
