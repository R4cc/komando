//! Defines the Row type which makes up lines in the grid.

use std::cmp::{max, min};
use std::ops::{Index, IndexMut, Range, RangeFrom, RangeFull, RangeTo, RangeToInclusive};
use std::{ptr, slice};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::grid::GridCell;
use crate::index::Column;
use crate::term::cell::ResetDiscriminant;

/// A row in the grid.
///
/// Komando patch: a row may store fewer cells than it is wide (see [`Row::trim`]). The cells
/// it doesn't store are blank ([`GridCell::blank`]): reading one gives the blank cell, and
/// anything that writes to the row, or hands out its cells as a mutable slice, stores them
/// all again first.
#[derive(Default, Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "RowData<T>"))]
pub struct Row<T> {
    /// The row's first cells; `len - inner.len()` blank cells follow them.
    inner: Vec<T>,

    /// Maximum number of occupied entries.
    ///
    /// This is the upper bound on the number of elements in the row, which have been modified
    /// since the last reset. All cells after this point are guaranteed to be equal.
    pub(crate) occ: usize,

    /// Komando patch: the number of cells in the row, stored or not.
    len: usize,
}

/// Komando patch: a row as serialized, its length optional, as alacritty writes rows without one.
#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RowData<T> {
    inner: Vec<T>,
    occ: usize,
    #[serde(default)]
    len: Option<usize>,
}

#[cfg(feature = "serde")]
impl<T> From<RowData<T>> for Row<T> {
    fn from(row: RowData<T>) -> Self {
        let len = max(row.len.unwrap_or(0), row.inner.len());
        Row { inner: row.inner, occ: row.occ, len }
    }
}

impl<T: GridCell + PartialEq> PartialEq for Row<T> {
    fn eq(&self, other: &Self) -> bool {
        // Komando patch: a trimmed row equals the same row stored in full.
        let (a, b) = if self.inner.len() <= other.inner.len() { (self, other) } else { (other, self) };
        let stored = a.inner.len();
        a.len == b.len
            && a.inner[..] == b.inner[..stored]
            && b.inner[stored..].iter().all(|cell| cell == T::blank())
    }
}

/// Komando patch: the fewest blank cells at the end of a row worth giving back (see
/// [`Row::trim`]): fewer aren't worth a reallocation.
const TRIM_MIN_CELLS: usize = 16;

impl<T: Default> Row<T> {
    /// Create a new terminal row.
    ///
    /// Ideally the `template` should be `Copy` in all performance sensitive scenarios.
    pub fn new(columns: usize) -> Row<T> {
        debug_assert!(columns >= 1);

        let mut inner: Vec<T> = Vec::with_capacity(columns);

        // This is a slightly optimized version of `std::vec::Vec::resize`.
        unsafe {
            let mut ptr = inner.as_mut_ptr();

            for _ in 1..columns {
                ptr::write(ptr, T::default());
                ptr = ptr.offset(1);
            }
            ptr::write(ptr, T::default());

            inner.set_len(columns);
        }

        Row { inner, occ: 0, len: columns }
    }

    /// Increase the number of columns in the row.
    ///
    /// Komando patch: the new cells are blank, so they aren't stored until written. A reset
    /// clears only the cells up to `occ` when the row's last cell already has the background it
    /// resets to, taking every cell past `occ` to match that last cell. Blank cells added in the
    /// default background break that for a row ending in anything else, such as a colored
    /// blank tail, so then the reset has to clear all the old cells.
    #[inline]
    pub fn grow(&mut self, columns: usize)
    where
        T: GridCell,
    {
        if self.len >= columns {
            return;
        }

        if self.inner.len() == self.len && self.inner.last().is_some_and(|last| !last.is_empty()) {
            self.occ = self.len;
        }
        self.len = columns;
    }

    /// Reduce the number of columns in the row.
    ///
    /// This will return all non-empty cells that were removed.
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>>
    where
        T: GridCell,
    {
        if self.len <= columns {
            return None;
        }

        self.len = columns;
        self.occ = min(self.occ, columns);
        // Komando patch: cells past the stored ones are blank, so nothing of them is returned.
        if self.inner.len() <= columns {
            return None;
        }

        // Komando patch: blank tails do not need a temporary allocation. A divider drag
        // otherwise allocates and discards one buffer per Scrollback row at every width.
        let index = self.inner[columns..].iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
        if index == 0 {
            self.inner.truncate(columns);
            None
        } else {
            let mut new_row = self.inner.split_off(columns);
            new_row.truncate(index);
            Some(new_row)
        }
    }

    /// Reset all cells in the row to the `template` cell.
    #[inline]
    pub fn reset<D>(&mut self, template: &T)
    where
        T: ResetDiscriminant<D> + GridCell,
        D: PartialEq,
    {
        debug_assert!(self.len != 0);

        // Komando patch: a reset row stores all its cells, as rows on screen do.
        self.store_all();

        // Mark all cells as dirty if template cell changed.
        let len = self.inner.len();
        if self.inner[len - 1].discriminant() != template.discriminant() {
            self.occ = len;
        }

        // Reset every dirty cell in the row.
        for item in &mut self.inner[0..self.occ] {
            item.reset(template);
        }

        self.occ = 0;
    }

    /// Komando patch: store every cell of a trimmed row again (see [`Row::trim`]).
    #[inline]
    pub fn store_all(&mut self) {
        if self.inner.len() < self.len {
            self.store_all_slow();
        }
    }

    #[cold]
    #[inline(never)]
    fn store_all_slow(&mut self) {
        // Exactly the width: rows on screen don't grow until a resize.
        self.inner.reserve_exact(self.len - self.inner.len());
        self.inner.resize_with(self.len, T::default);
    }

    /// Komando patch: direct access to the cell slice and occupancy counter for
    /// `Term::process_ground`, avoiding per-run `occ` updates and bounds checks. Every cell is
    /// stored first.
    #[inline(always)]
    pub(crate) fn as_mut_slice_and_occ(&mut self) -> (&mut [T], &mut usize) {
        self.store_all();
        (&mut self.inner, &mut self.occ)
    }

    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.store_all();
        self.occ = self.inner.len();
        self.inner.last_mut()
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>)
    where
        T: GridCell,
    {
        // Komando patch: the appended cells go after the blank ones not stored.
        self.store_all();
        self.occ += vec.len();
        self.len += vec.len();
        self.inner.append(vec);
    }

    /// Take the first `at` cells out of the row.
    ///
    /// Komando patch: blank cells not stored are handed out too, so the result holds `at` cells.
    #[inline]
    pub fn front_split_off(&mut self, at: usize) -> Vec<T> {
        self.occ = self.occ.saturating_sub(at);
        self.len -= at;

        if at > self.inner.len() {
            let mut split = std::mem::take(&mut self.inner);
            split.reserve_exact(at - split.len());
            split.resize_with(at, T::default);
            return split;
        }

        let mut split = self.inner.split_off(at);
        std::mem::swap(&mut split, &mut self.inner);
        split
    }

    /// Komando patch: all the row's cells as a mutable slice, every one stored.
    #[inline]
    pub fn cells_mut(&mut self) -> &mut [T] {
        self.store_all();
        self.occ = self.inner.len();
        &mut self.inner
    }
}

impl<T: GridCell + PartialEq> Row<T> {
    /// Komando patch: stop storing the blank cells at the end of the row and give back their
    /// memory, if there are at least `TRIM_MIN_CELLS` of them. Returns whether it did.
    ///
    /// Most lines are much shorter than the terminal is wide, and a full history of full-width
    /// rows took several hundred MB. A row with a colored background, or that wraps, ends in a
    /// cell that isn't blank and stays as it is. Anything that writes to the row stores its
    /// cells again.
    ///
    /// The cells kept move to an allocation of their own rather than the row's being shrunk in
    /// place: that left a hole too small for a whole row after every trimmed one, and the
    /// process took twice the memory its rows did.
    pub fn trim(&mut self) -> bool {
        let blank = T::blank();
        let stored = self.inner.len();
        match self.inner.last() {
            Some(last) if last == blank => {},
            _ => return false,
        }

        // Every cell past `occ` equals the last one, so only the occupied ones are looked at.
        let mut keep = min(self.occ, stored);
        while keep > 0 && self.inner[keep - 1] == *blank {
            keep -= 1;
        }
        if stored - keep < TRIM_MIN_CELLS {
            return false;
        }
        debug_assert!(self.inner[keep..].iter().all(|cell| cell == blank));

        self.inner.truncate(keep);
        let mut kept = Vec::with_capacity(keep);
        kept.extend(self.inner.drain(..));
        self.inner = kept;
        self.occ = keep;
        true
    }
}

#[allow(clippy::len_without_is_empty)]
impl<T> Row<T> {
    /// Komando patch: ask the CPU to start loading the cells `reset` will touch (the occupied
    /// ones and the last one, whose discriminant it checks). A row recycled from a full
    /// Scrollback was last touched a whole Scrollback ago and is no longer in any cache; loaded
    /// one scroll ahead, the reset that recycles it doesn't wait for main memory.
    /// Kept out of line so it doesn't weigh on the inlining of the scroll it's called from.
    #[inline(never)]
    pub fn prefetch(&self) {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
            let len = self.inner.len();
            if len == 0 {
                return;
            }
            let base = self.inner.as_ptr().cast::<i8>();
            let size = std::mem::size_of::<T>();
            let occupied = self.occ.min(len) * size;
            let mut offset = 0;
            // SAFETY: prefetching never faults, and every address is inside the row's cells.
            unsafe {
                while offset < occupied {
                    _mm_prefetch::<_MM_HINT_T0>(base.add(offset));
                    offset += 64;
                }
                _mm_prefetch::<_MM_HINT_T0>(base.add((len - 1) * size));
            }
        }
    }

    /// Komando patch: prefetch the start of a fresh blank row where upcoming text will land.
    #[inline]
    pub fn prefetch_write(&self) {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
            let bytes = self.inner.len() * std::mem::size_of::<T>();
            if bytes == 0 {
                return;
            }
            let base = self.inner.as_ptr().cast::<i8>();
            let limit = bytes.min(512);
            let mut offset = 0;
            // SAFETY: prefetching never faults, and every address is inside the row's cells.
            unsafe {
                while offset < limit {
                    _mm_prefetch::<_MM_HINT_T0>(base.add(offset));
                    offset += 64;
                }
            }
        }
    }

    #[inline]
    pub fn from_vec(vec: Vec<T>, occ: usize) -> Row<T> {
        let len = vec.len();
        Row { inner: vec, occ, len }
    }

    /// Komando patch: a blank row that stores no cells (see [`Row::trim`]).
    #[inline]
    pub fn without_cells(columns: usize) -> Row<T> {
        Row { inner: Vec::new(), occ: 0, len: columns }
    }

    /// Komando patch: make this a row `columns` wide that stores the cells `fill` adds, at most
    /// `columns`, in the allocation it has.
    #[inline]
    pub(crate) fn refill(&mut self, columns: usize, fill: impl FnOnce(&mut Vec<T>)) {
        self.inner.clear();
        fill(&mut self.inner);
        debug_assert!(self.inner.len() <= columns);
        self.occ = self.inner.len();
        self.len = columns;
    }

    /// The number of cells in the row, stored or not.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Komando patch: the cells the row stores, its first ones. The rest, up to [`Row::len`],
    /// are blank.
    #[inline]
    pub fn cells(&self) -> &[T] {
        &self.inner
    }

    /// Komando patch: whether the row stores fewer cells than it has (see [`Row::trim`]).
    #[inline]
    pub fn is_trimmed(&self) -> bool {
        self.inner.len() < self.len
    }

    /// Komando patch: the memory the row's cells take, in cells.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.inner.capacity()
    }

    /// Komando patch: fit the row's allocation to the cells it stores.
    #[inline]
    pub fn shrink_to_fit(&mut self) {
        self.inner.shrink_to_fit();
    }

    #[inline]
    pub fn last(&self) -> Option<&T>
    where
        T: GridCell,
    {
        if self.inner.len() < self.len { Some(T::blank()) } else { self.inner.last() }
    }

    #[inline]
    pub fn append_front(&mut self, mut vec: Vec<T>) {
        self.occ += vec.len();
        self.len += vec.len();

        vec.append(&mut self.inner);
        self.inner = vec;
    }

    /// Check if all cells in the row are empty.
    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        // Komando patch: the cells not stored are blank.
        self.inner.iter().all(GridCell::is_empty)
    }

    /// Komando patch: every cell of the row, stored or not.
    #[inline]
    pub fn iter(&self) -> Cells<'_, T>
    where
        T: GridCell,
    {
        Cells { stored: self.inner.iter(), blank: T::blank(), blanks: self.len - self.inner.len() }
    }

    #[cold]
    #[inline(never)]
    fn unstored(&self, index: usize) -> &T
    where
        T: GridCell,
    {
        assert!(index < self.len, "column {index} is past the end of a row of {}", self.len);
        T::blank()
    }
}

/// Komando patch: the cells of a row, the ones it doesn't store given as the blank cell.
#[derive(Clone, Debug)]
pub struct Cells<'a, T> {
    stored: slice::Iter<'a, T>,
    blank: &'a T,
    blanks: usize,
}

impl<'a, T> Iterator for Cells<'a, T> {
    type Item = &'a T;

    #[inline]
    fn next(&mut self) -> Option<&'a T> {
        match self.stored.next() {
            Some(cell) => Some(cell),
            None if self.blanks > 0 => {
                self.blanks -= 1;
                Some(self.blank)
            },
            None => None,
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.stored.len() + self.blanks;
        (len, Some(len))
    }
}

impl<T> DoubleEndedIterator for Cells<'_, T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.blanks > 0 {
            self.blanks -= 1;
            Some(self.blank)
        } else {
            self.stored.next_back()
        }
    }
}

impl<T> ExactSizeIterator for Cells<'_, T> {}

impl<'a, T: GridCell> IntoIterator for &'a Row<T> {
    type IntoIter = Cells<'a, T>;
    type Item = &'a T;

    #[inline]
    fn into_iter(self) -> Cells<'a, T> {
        self.iter()
    }
}

impl<'a, T: Default> IntoIterator for &'a mut Row<T> {
    type IntoIter = slice::IterMut<'a, T>;
    type Item = &'a mut T;

    #[inline]
    fn into_iter(self) -> slice::IterMut<'a, T> {
        self.cells_mut().iter_mut()
    }
}

impl<T: GridCell> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        match self.inner.get(index.0) {
            Some(cell) => cell,
            None => self.unstored(index.0),
        }
    }
}

impl<T: GridCell + Default> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        if index.0 >= self.inner.len() {
            self.store_all();
        }
        self.occ = max(self.occ, *index + 1);
        &mut self.inner[index.0]
    }
}

// Komando patch: slices of a row reach only the cells it stores (see `Row::cells`); a mutable
// slice stores them all first.

impl<T> Index<Range<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: Range<Column>) -> &[T] {
        &self.inner[(index.start.0)..(index.end.0)]
    }
}

impl<T: Default> IndexMut<Range<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Range<Column>) -> &mut [T] {
        self.store_all();
        self.occ = max(self.occ, *index.end);
        &mut self.inner[(index.start.0)..(index.end.0)]
    }
}

impl<T> Index<RangeTo<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeTo<Column>) -> &[T] {
        &self.inner[..(index.end.0)]
    }
}

impl<T: Default> IndexMut<RangeTo<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeTo<Column>) -> &mut [T] {
        self.store_all();
        self.occ = max(self.occ, *index.end);
        &mut self.inner[..(index.end.0)]
    }
}

impl<T> Index<RangeFrom<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeFrom<Column>) -> &[T] {
        &self.inner[(index.start.0)..]
    }
}

impl<T: Default> IndexMut<RangeFrom<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeFrom<Column>) -> &mut [T] {
        self.store_all();
        self.occ = self.len();
        &mut self.inner[(index.start.0)..]
    }
}

impl<T> Index<RangeFull> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, _: RangeFull) -> &[T] {
        &self.inner[..]
    }
}

impl<T: Default> IndexMut<RangeFull> for Row<T> {
    #[inline]
    fn index_mut(&mut self, _: RangeFull) -> &mut [T] {
        self.cells_mut()
    }
}

impl<T> Index<RangeToInclusive<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeToInclusive<Column>) -> &[T] {
        &self.inner[..=(index.end.0)]
    }
}

impl<T: Default> IndexMut<RangeToInclusive<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeToInclusive<Column>) -> &mut [T] {
        self.store_all();
        self.occ = max(self.occ, *index.end + 1);
        &mut self.inner[..=(index.end.0)]
    }
}
