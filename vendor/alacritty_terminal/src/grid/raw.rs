//! Komando patch: lines kept as the bytes that printed them.
//!
//! A line of output is about 100 bytes but, as cells, 24 bytes for every column it uses: 2 to 4
//! KB. During a flood almost no line is ever looked at, so writing its cells is wasted memory
//! traffic. A line that qualifies (see `term::raw_lines`) is stored here as its bytes instead,
//! and its cells are made the first time something reads the row.
//!
//! Every place of the grid's ring is a [`Slot`]: a [`Row`] of cells, a [`RawLine`], or both once
//! a raw line was read. The bytes live in the [`RawStore`]'s slabs. A slab counts the lines that
//! point into it and is used again once there are none, so a full Scrollback allocates nothing.

use std::cell::OnceCell;

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Row;
use crate::term::cell::Flags;
use crate::vte::ansi::{Color, NamedColor};

/// Size of a slab, and so the most bytes one batch of lines may have.
pub(crate) const SLAB: usize = 256 * 1024;

/// Unused slabs kept for the next lines.
const SPARE_SLABS: usize = 2;

const NO_SLAB: u32 = u32::MAX;

/// One row of the terminal as bytes: where they are, and what the terminal's state was where
/// they start. The background is always the default one there.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawLine {
    /// Where the bytes start: in what was scanned, then in the slab.
    pub offset: u32,
    pub fg: Color,
    /// Where the bytes are, once stored.
    pub slab: u32,
    pub len: u16,
    /// Cells up to the last one written.
    pub cols: u16,
    pub flags: Flags,
    /// The line goes on in the next row.
    pub wraps: bool,
}

impl RawLine {
    /// No raw line.
    const NONE: Self = Self {
        offset: 0,
        fg: Color::Named(NamedColor::Foreground),
        slab: NO_SLAB,
        len: 0,
        cols: 0,
        flags: Flags::empty(),
        wraps: false,
    };

    #[inline(always)]
    pub(crate) fn new(offset: usize, len: usize, cols: usize, fg: Color, flags: Flags) -> Self {
        Self {
            offset: offset as u32,
            fg,
            len: len as u16,
            cols: cols as u16,
            flags,
            ..Self::NONE
        }
    }
}

/// Makes the cells of a line `columns` wide into the row given, whose allocation it reuses.
pub(crate) type Decode<T> = fn(&RawLine, &[u8], usize, &mut Row<T>);

/// Appends to the bytes given the ones that `Decode` makes the row's cells from again, if there
/// are any (and few enough to be worth it). The bytes it appended are to be dropped otherwise.
pub(crate) type Encode<T> = fn(&Row<T>, &mut Vec<u8>) -> Option<RawLine>;

/// Splits a line that wrapped at one width into the rows it wraps into at another. Given the
/// line's bytes, its rows (their bytes follow each other), the two widths and where the new rows
/// go, offsets from the start of the bytes. Returns `false` if only their cells can tell.
pub(crate) type Rewrap = fn(&[u8], &[RawLine], usize, usize, &mut Vec<RawLine>) -> bool;

/// How raw lines are made and read.
pub(crate) struct Codec<T> {
    pub decode: Decode<T>,
    pub encode: Encode<T>,
    pub rewrap: Rewrap,
}

impl<T> Clone for Codec<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Codec<T> {}

/// One place in the grid's ring. Without a raw line, the row is always there.
#[derive(Clone, Debug)]
pub(crate) struct Slot<T> {
    row: OnceCell<Row<T>>,
    raw: RawLine,
}

impl<T> From<Row<T>> for Slot<T> {
    #[inline]
    fn from(row: Row<T>) -> Self {
        Self { row: OnceCell::from(row), raw: RawLine::NONE }
    }
}

impl<T> Slot<T> {
    /// Whether the slot holds a raw line, its cells made or not.
    #[inline(always)]
    pub(crate) fn is_raw(&self) -> bool {
        self.raw.slab != NO_SLAB
    }

    /// The raw line, if the slot holds one.
    #[inline(always)]
    pub(crate) fn raw(&self) -> Option<&RawLine> {
        self.is_raw().then_some(&self.raw)
    }

    /// The row, unless it's a raw line whose cells weren't made yet.
    #[inline(always)]
    pub(crate) fn stored(&self) -> Option<&Row<T>> {
        self.row.get()
    }

    /// Forget the cells made of a raw line.
    pub(crate) fn drop_decoded(&mut self) {
        if self.is_raw() {
            self.row.take();
        }
    }
}

#[cfg(feature = "serde")]
impl<T: Serialize> Serialize for Slot<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.row.get() {
            Some(row) => row.serialize(serializer),
            None => Err(serde::ser::Error::custom("raw line: truncate the grid first")),
        }
    }
}

#[cfg(feature = "serde")]
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Slot<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Row::deserialize(deserializer).map(Self::from)
    }
}

#[derive(Clone, Debug, Default)]
struct Slab {
    bytes: Vec<u8>,
    /// Lines whose bytes are here.
    live: u32,
}

/// The bytes of a grid's raw lines.
#[derive(Clone)]
pub(crate) struct RawStore<T> {
    slabs: Vec<Slab>,
    /// Places in `slabs` without bytes, for new slabs.
    free: Vec<u32>,
    spare: Vec<Vec<u8>>,
    /// The slab new lines go to.
    current: u32,
    /// The width of every raw line's row.
    columns: usize,
    codec: Option<Codec<T>>,
    /// The bytes `encode` makes, before they go to a slab.
    packed: Vec<u8>,
}

impl<T> Default for RawStore<T> {
    fn default() -> Self {
        Self {
            slabs: Vec::new(),
            free: Vec::new(),
            spare: Vec::new(),
            current: NO_SLAB,
            columns: 0,
            codec: None,
            packed: Vec::new(),
        }
    }
}

impl<T> std::fmt::Debug for RawStore<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawStore")
            .field("slabs", &self.slabs.len())
            .field("columns", &self.columns)
            .finish()
    }
}

impl<T> RawStore<T> {
    #[inline]
    pub(crate) fn columns(&self) -> usize {
        self.columns
    }

    /// Every raw line's row is `columns` wide from now on.
    pub(crate) fn set_columns(&mut self, columns: usize) {
        self.columns = columns;
    }

    /// Without a codec, no row is kept as bytes.
    pub(crate) fn set_codec(&mut self, codec: Codec<T>) {
        self.codec = Some(codec);
    }

    /// Keep the row in the slot, `columns` wide, as the bytes that would print it, if it can be.
    /// Returns whether the slot holds a raw line now, without cells.
    pub(crate) fn pack(&mut self, slot: &mut Slot<T>, columns: usize) -> bool {
        if slot.is_raw() {
            slot.row.take();
            return true;
        }
        let (Some(codec), Some(row)) = (self.codec, slot.row.get()) else { return false };
        let mut packed = std::mem::take(&mut self.packed);
        packed.clear();
        let line = (codec.encode)(row, &mut packed);
        if let Some(line) = line {
            self.columns = columns;
            let (slab, offset) = self.store(&packed, 1);
            self.put(slot, RawLine { offset, ..line }, slab);
        }
        self.packed = packed;
        line.is_some()
    }

    /// Wrap a line at `columns` instead, without making its cells. `rows` are its rows, the last
    /// first; the new ones take their place, in the same order. Returns `false` and leaves them as
    /// they are if they aren't in one piece or only their cells can tell where they wrap.
    pub(crate) fn rewrap(&mut self, rows: &mut Vec<Slot<T>>, columns: usize, lines: &mut Vec<RawLine>) -> bool {
        let Some(codec) = self.codec else { return false };
        lines.clear();
        lines.extend(rows.iter().rev().map(|slot| slot.raw));
        let in_one_piece = |pair: &[RawLine]| {
            pair[0].slab == pair[1].slab && pair[0].offset + pair[0].len as u32 == pair[1].offset
        };
        if !lines.windows(2).all(in_one_piece) {
            return false;
        }
        let old = lines.len();
        let (first, last) = (lines[0], lines[old - 1]);
        let slab = &mut self.slabs[first.slab as usize];
        let bytes = &slab.bytes[first.offset as usize..last.offset as usize + last.len as usize];
        let mut new = Vec::new();
        if !(codec.rewrap)(bytes, lines, self.columns, columns, &mut new) {
            return false;
        }
        slab.live = slab.live + new.len() as u32 - old as u32;
        rows.clear();
        rows.extend(new.iter().rev().map(|line| Slot {
            row: OnceCell::new(),
            raw: RawLine { offset: first.offset + line.offset, slab: first.slab, ..*line },
        }));
        true
    }

    /// Store the bytes of `lines` lines in one piece. Returns the slab and where they start in it.
    #[inline]
    pub(crate) fn store(&mut self, bytes: &[u8], lines: usize) -> (u32, u32) {
        let id = self.with_room(bytes.len());
        let slab = &mut self.slabs[id as usize];
        let start = slab.bytes.len() as u32;
        slab.bytes.extend_from_slice(bytes);
        slab.live += lines as u32;
        (id, start)
    }

    #[inline]
    fn with_room(&mut self, len: usize) -> u32 {
        if let Some(slab) = self.slabs.get_mut(self.current as usize) {
            if slab.live == 0 {
                slab.bytes.clear();
            }
            if slab.bytes.capacity() - slab.bytes.len() >= len {
                return self.current;
            }
        }
        self.next_slab(len)
    }

    #[cold]
    #[inline(never)]
    fn next_slab(&mut self, len: usize) -> u32 {
        let last = std::mem::replace(&mut self.current, NO_SLAB);
        if self.slabs.get(last as usize).is_some_and(|slab| slab.live == 0) {
            self.retire(last);
        }
        let bytes = match self.spare.pop() {
            Some(bytes) if bytes.capacity() >= len => bytes,
            _ => Vec::with_capacity(SLAB.max(len)),
        };
        let slab = Slab { bytes, live: 0 };
        self.current = match self.free.pop() {
            Some(id) => {
                self.slabs[id as usize] = slab;
                id
            },
            None => {
                self.slabs.push(slab);
                (self.slabs.len() - 1) as u32
            },
        };
        self.current
    }

    /// No line points into slab `id` any more, and no new ones go there.
    #[cold]
    #[inline(never)]
    fn retire(&mut self, id: u32) {
        let mut bytes = std::mem::take(&mut self.slabs[id as usize].bytes);
        if self.spare.len() < SPARE_SLABS && bytes.capacity() == SLAB {
            bytes.clear();
            self.spare.push(bytes);
        }
        self.free.push(id);
    }

    /// Give back the memory of slabs without lines.
    pub(crate) fn release_spare(&mut self) {
        self.spare = Vec::new();
        self.packed = Vec::new();
        let current = self.current;
        if self.slabs.get(current as usize).is_some_and(|slab| slab.live == 0) {
            self.current = NO_SLAB;
            self.slabs[current as usize].bytes = Vec::new();
            self.free.push(current);
        }
    }

    /// The slot's raw line, if any, is no longer needed.
    #[inline(always)]
    pub(crate) fn release(&mut self, slot: &mut Slot<T>) {
        let id = std::mem::replace(&mut slot.raw.slab, NO_SLAB);
        if id == NO_SLAB {
            return;
        }
        let slab = &mut self.slabs[id as usize];
        slab.live -= 1;
        if slab.live == 0 && id != self.current {
            self.retire(id);
        }
    }

    /// Put `line`, stored in slab `id`, into the slot in place of what it holds.
    #[inline(always)]
    pub(crate) fn put(&mut self, slot: &mut Slot<T>, line: RawLine, id: u32) {
        self.release(slot);
        if slot.row.get().is_some() {
            drop_row(slot);
        }
        slot.raw = RawLine { slab: id, ..line };
    }

    /// The slot gets a blank row that stores no cells, in place of what it holds.
    #[inline]
    pub(crate) fn blank(&mut self, slot: &mut Slot<T>, columns: usize) {
        self.release(slot);
        *slot = Slot::from(Row::without_cells(columns));
    }

    /// The bytes of `line`.
    #[inline]
    pub(crate) fn bytes(&self, line: &RawLine) -> &[u8] {
        let start = line.offset as usize;
        &self.slabs[line.slab as usize].bytes[start..start + line.len as usize]
    }

    /// Make the cells of the slot's raw line into `row`.
    pub(crate) fn decode(&self, slot: &Slot<T>, row: &mut Row<T>) {
        let codec = self.codec.expect("raw lines come with a codec");
        (codec.decode)(&slot.raw, self.bytes(&slot.raw), self.columns, row);
    }

    /// The slot's row, its cells made now if they weren't yet.
    #[inline(always)]
    pub(crate) fn row<'a>(&self, slot: &'a Slot<T>) -> &'a Row<T> {
        match slot.row.get() {
            Some(row) => row,
            None => self.row_slow(slot),
        }
    }

    #[cold]
    #[inline(never)]
    fn row_slow<'a>(&self, slot: &'a Slot<T>) -> &'a Row<T> {
        slot.row.get_or_init(|| {
            let mut row = Row::without_cells(self.columns);
            self.decode(slot, &mut row);
            row
        })
    }

    /// The slot's row to write to. It stops being a raw line.
    #[inline(always)]
    pub(crate) fn row_mut<'a>(&mut self, slot: &'a mut Slot<T>) -> &'a mut Row<T> {
        if slot.is_raw() {
            self.row(slot);
            self.release(slot);
        }
        slot.row.get_mut().expect("a slot without a raw line has a row")
    }

    /// The slot's row, taken out of it.
    pub(crate) fn into_row(&mut self, mut slot: Slot<T>) -> Row<T> {
        self.row_mut(&mut slot);
        slot.row.into_inner().expect("made above")
    }

    /// Check the slabs' counts against the lines in `slots`, all there are.
    #[cfg(test)]
    pub(crate) fn assert_counts<'a>(&self, slots: impl Iterator<Item = &'a Slot<T>>)
    where
        T: 'a,
    {
        let mut live = vec![0; self.slabs.len()];
        for slot in slots.filter(|slot| slot.is_raw()) {
            live[slot.raw.slab as usize] += 1;
        }
        assert_eq!(live, self.slabs.iter().map(|slab| slab.live).collect::<Vec<_>>());
        for (id, slab) in self.slabs.iter().enumerate() {
            let used = slab.live > 0 || id as u32 == self.current;
            assert_eq!(used, !self.free.contains(&(id as u32)), "slab {id}");
        }
    }
}

#[cold]
#[inline(never)]
fn drop_row<T>(slot: &mut Slot<T>) {
    slot.row.take();
}
