use std::cmp::max;
use std::mem;
use std::mem::MaybeUninit;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{Row, RowSource};
use crate::index::Line;

/// Maximum number of buffered lines outside of the grid for performance optimization.
const MAX_CACHE_SIZE: usize = 1_000;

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
    inner: Vec<Row<T>>,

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

        self.inner == other.inner && self.len == other.len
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
        inner.resize_with(visible_lines, || Row::new(columns));

        Storage {
            inner,
            zero: 0,
            visible_lines,
            len: visible_lines,
            row_source: None,
            recycled: Recycled::default(),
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

        let columns = self[Line(0)].len();
        self.initialize(additional_lines, columns);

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
        self.rezero();

        self.inner.truncate(self.len);
    }

    /// Komando patch: take every history row out of the buffer, oldest first.
    pub fn take_history(&mut self) -> Vec<Row<T>> {
        self.truncate();
        let mut rows = self.inner.split_off(self.visible_lines);
        self.len = self.visible_lines;
        rows.reverse();
        rows
    }

    /// Komando patch: put `rows` (oldest first) back above the oldest history row.
    pub fn put_history_above(&mut self, rows: impl DoubleEndedIterator<Item = Row<T>>) {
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
        if self.len + additional_rows > self.inner.len() {
            let old_len = self.inner.len();
            let added = max(additional_rows, MAX_CACHE_SIZE);
            // Komando patch: on large rings where the tail (`old_len - zero`) is shorter than
            // `zero` (normal scrollback growth), insert the new rows right before `self.zero`
            // by rotating only `self.inner[self.zero..]` (`O(N)` total across growth instead
            // of `O(N^2)` from rezeroing the whole ring every `MAX_CACHE_SIZE` lines).
            let rotate_tail =
                self.zero > 0 && old_len >= MAX_CACHE_SIZE && old_len - self.zero <= self.zero;
            if !rotate_tail {
                self.rezero();
            }

            let realloc_size = old_len + added;
            // Komando patch: rows from the row source first, as far as it has them ready.
            if self.row_source.is_some() {
                self.take_rows(realloc_size, columns);
            }
            self.inner.resize_with(realloc_size, || Row::new(columns));
            if rotate_tail {
                self.inner[self.zero..].rotate_right(added);
                self.zero += added;
            }
        }

        self.len += additional_rows;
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
        let start = self.inner.len();
        let rows_left = max_rows.saturating_sub(realloc_size);
        source.take_rows(columns, realloc_size - start, rows_left, &mut self.inner);
        // Never more rows than asked for, and none of another width.
        let taken = &self.inner[start..];
        if taken.len() > realloc_size - start || taken.iter().any(|row| row.len() != columns) {
            self.inner.truncate(start);
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Swap implementation for Row<T>.
    ///
    /// Exploits the known size of Row<T> to produce a slightly more efficient
    /// swap than going through slice::swap.
    ///
    /// The default implementation from swap generates 8 movups and 4 movaps
    /// instructions. This implementation achieves the swap in only 8 movups
    /// instructions.
    pub fn swap(&mut self, a: Line, b: Line) {
        // Komando patch: `Row` has a third field, its length, so it is five qwords now.
        const { assert!(mem::size_of::<Row<T>>() == mem::size_of::<usize>() * 5) };

        let a = self.compute_index(a);
        let b = self.compute_index(b);

        unsafe {
            // Cast to a qword array to opt out of copy restrictions and avoid
            // drop hazards. Byte array is no good here since for whatever
            // reason LLVM won't optimized it.
            let a_ptr = self.inner.as_mut_ptr().add(a) as *mut MaybeUninit<usize>;
            let b_ptr = self.inner.as_mut_ptr().add(b) as *mut MaybeUninit<usize>;

            // Copy 1 qword at a time.
            //
            // The optimizer unrolls this loop and vectorizes it.
            let mut tmp: MaybeUninit<usize>;
            for i in 0..5 {
                tmp = *a_ptr.offset(i);
                *a_ptr.offset(i) = *b_ptr.offset(i);
                *b_ptr.offset(i) = tmp;
            }
        }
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

    /// Komando patch: rotate the grid up by one line without integer division.
    #[inline]
    pub(crate) fn rotate_up_one(&mut self) {
        let len = self.inner.len();
        self.zero = if self.zero == 0 { len - 1 } else { self.zero - 1 };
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
                self.inner[prev].prefetch();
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
                    mem::swap(&mut self.inner[index], &mut row);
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
        &mut self.inner[self.zero]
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
        mem::swap(&mut self.inner[index], &mut row);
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
    pub fn replace_inner(&mut self, vec: Vec<Row<T>>) {
        self.len = vec.len();
        self.inner = vec;
        self.zero = 0;
    }

    /// Remove all rows from storage.
    #[inline]
    pub fn take_all(&mut self) -> Vec<Row<T>> {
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
        &self.inner[index]
    }
}

impl<T> IndexMut<Line> for Storage<T> {
    #[inline]
    fn index_mut(&mut self, index: Line) -> &mut Self::Output {
        let index = self.compute_index(index);
        &mut self.inner[index]
    }
}

#[cfg(test)]
mod tests {
    use crate::grid::GridCell;
    use crate::grid::row::Row;
    use crate::grid::storage::{MAX_CACHE_SIZE, Recycled, Storage};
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

        storage[Line(0)] = filled_row('0');
        storage[Line(1)] = filled_row('1');
        storage[Line(2)] = filled_row('2');

        storage.zero += 1;

        assert_eq!(storage[Line(0)], filled_row('2'));
        assert_eq!(storage[Line(1)], filled_row('0'));
        assert_eq!(storage[Line(2)], filled_row('1'));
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
    ///   ...
    ///   MAX_CACHE_SIZE: \0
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
        };
        expected.inner.append(&mut vec![filled_row('\0'); MAX_CACHE_SIZE]);

        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
    ///   ...
    ///   MAX_CACHE_SIZE: \0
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
        };
        expected.inner.append(&mut vec![filled_row('\0'); MAX_CACHE_SIZE]);

        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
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
        };
        assert_eq!(storage.inner, shrinking_expected.inner);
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
        };

        assert_eq!(storage.inner, growing_expected.inner);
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
        let expected_init_size = std::cmp::max(init_size, MAX_CACHE_SIZE);
        expected_inner.append(&mut vec![filled_row('\0'); expected_init_size]);
        let expected_storage =
            Storage { inner: expected_inner, zero: 0, visible_lines: 0, len: 9, row_source: None, recycled: Recycled::default() };

        assert_eq!(storage.len, expected_storage.len);
        assert_eq!(storage.zero, expected_storage.zero);
        assert_eq!(storage.inner, expected_storage.inner);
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
        };

        storage.rotate(2);

        assert!(storage.zero < storage.inner.len());
    }

    fn filled_row(content: char) -> Row<char> {
        let mut row = Row::new(1);
        row[Column(0)] = content;
        row
    }
}
