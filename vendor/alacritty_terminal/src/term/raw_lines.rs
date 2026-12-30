//! Komando patch: which lines of output are kept as bytes (see `grid::raw`), and their cells.
//!
//! [`scan`] takes whole lines, up to and including their CR LF, that only hold text, color and
//! attribute changes (SGR), tabs and `CSI K` after the text. Printed on a blank bottom line,
//! such a line changes nothing but its own rows, the style and the cursor, so its rows can be
//! made later, by [`decode`], from its bytes and the style it started with.
//!
//! Lines of ASCII, SGR and the commonest two- and three-byte letters that fit in one row are
//! recognized 64 bytes at a time: every byte class becomes a bit mask, and the shape of the
//! escape sequences and the width of the line follow from the masks. [`scan_line`] looks at the
//! rest one character at a time.

use std::ops::Range;

use unicode_width::UnicodeWidthChar;

use super::{INITIAL_TABSTOPS, apply_sgr_param};
use crate::grid::Row;
use crate::grid::raw::{Codec, RawLine};
use crate::term::cell::{Cell, Flags};
use crate::vte::ansi::{Color, NamedColor, Rgb};

pub(super) const CODEC: Codec<Cell> = Codec { decode, encode, rewrap };

/// The most bytes and rows of one batch: both fit in the first level caches.
pub(super) const BATCH_BYTES: usize = 64 * 1024;
const BATCH_ROWS: usize = 1024;

/// The most parameters vte takes. It ignores sequences with more.
const MAX_PARAMS: usize = 32;

const ESC: u8 = 0x1b;

/// What the cursor's template sets on the cells it writes, but for extra storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Style {
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
}

impl Style {
    pub(super) const DEFAULT: Self = Self {
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        flags: Flags::empty(),
    };

    /// Rows scrolled in are filled with the background, which a raw line doesn't record.
    #[inline(always)]
    pub(super) fn has_default_bg(&self) -> bool {
        self.bg == Self::DEFAULT.bg
    }
}

/// What the terminal lets a line do.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rules {
    pub columns: usize,
    /// Long lines go on in the next row (DECAWM).
    pub wrap: bool,
    /// Tab stops are every eight columns.
    pub tabs: bool,
}

/// Find the lines at the start of `bytes` that can be kept as bytes, printed from the start of a
/// blank row with `style`. Appends their rows to `rows`, sets `style` to the style after them and
/// returns how many bytes they are.
pub(super) fn scan(bytes: &[u8], rules: Rules, style: &mut Style, rows: &mut Vec<RawLine>) -> usize {
    if !style.has_default_bg() {
        return 0;
    }
    let bytes = &bytes[..bytes.len().min(BATCH_BYTES)];
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::is_x86_feature_detected as has;
        if has!("avx2") && has!("bmi1") && has!("bmi2") && has!("lzcnt") && has!("popcnt") {
            // SAFETY: the CPU has these features.
            return unsafe { scan_avx2(bytes, rules, style, rows) };
        }
    }
    scan_blocks::<Portable>(bytes, rules, style, rows)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
unsafe fn scan_avx2(bytes: &[u8], rules: Rules, style: &mut Style, rows: &mut Vec<RawLine>) -> usize {
    scan_blocks::<Avx2>(bytes, rules, style, rows)
}

type Block = [u8; 64];

/// Bit `i` of each mask is about byte `i` of the block.
#[derive(Clone, Copy, Default)]
struct Text {
    printable: u64,
    esc: u64,
    cr: u64,
    lf: u64,
    /// Bytes from 0x80 on.
    high: u64,
}

#[derive(Clone, Copy, Default)]
struct Sgr {
    bracket: u64,
    /// Digits and semicolons.
    param: u64,
    m: u64,
    five: u64,
    eight: u64,
}

#[derive(Clone, Copy, Default)]
struct Utf8 {
    /// Bytes 0x80 to 0xbf.
    tail: u64,
    /// First bytes of two-byte characters that are all one cell wide.
    narrow: u64,
    /// First bytes of CJK ideographs, all two cells wide, and 0xe4 among them: those after it
    /// only are if the second byte is one of `late`.
    wide: u64,
    e4: u64,
    /// Bytes 0xb8 to 0xbf.
    late: u64,
}

trait Classify {
    fn text(block: &Block) -> Text;
    fn sgr(block: &Block) -> Sgr;
    fn utf8(block: &Block) -> Utf8;
}

/// Whether the two-byte characters starting with `byte` are all one cell wide.
#[inline(always)]
const fn is_narrow_lead(byte: u8) -> bool {
    matches!(byte, 0xc3..=0xcb | 0xd0 | 0xd1 | 0xd3)
}

struct Portable;

impl Portable {
    #[inline(always)]
    fn mask(block: &Block, is: impl Fn(u8) -> bool) -> u64 {
        let mut mask = 0;
        for (i, &byte) in block.iter().enumerate() {
            mask |= (is(byte) as u64) << i;
        }
        mask
    }
}

impl Classify for Portable {
    #[inline(always)]
    fn text(block: &Block) -> Text {
        Text {
            printable: Self::mask(block, |b| (0x20..=0x7e).contains(&b)),
            esc: Self::mask(block, |b| b == ESC),
            cr: Self::mask(block, |b| b == b'\r'),
            lf: Self::mask(block, |b| b == b'\n'),
            high: Self::mask(block, |b| b >= 0x80),
        }
    }

    #[inline(always)]
    fn sgr(block: &Block) -> Sgr {
        Sgr {
            bracket: Self::mask(block, |b| b == b'['),
            param: Self::mask(block, |b| b.is_ascii_digit() || b == b';'),
            m: Self::mask(block, |b| b == b'm'),
            five: Self::mask(block, |b| b == b'5'),
            eight: Self::mask(block, |b| b == b'8'),
        }
    }

    #[inline(always)]
    fn utf8(block: &Block) -> Utf8 {
        Utf8 {
            tail: Self::mask(block, |b| (0x80..=0xbf).contains(&b)),
            narrow: Self::mask(block, is_narrow_lead),
            wide: Self::mask(block, |b| (0xe4..=0xe9).contains(&b)),
            e4: Self::mask(block, |b| b == 0xe4),
            late: Self::mask(block, |b| (0xb8..=0xbf).contains(&b)),
        }
    }
}

/// Only used from `scan_avx2`, on CPUs with the features it enables.
#[cfg(target_arch = "x86_64")]
struct Avx2;

#[cfg(target_arch = "x86_64")]
impl Classify for Avx2 {
    #[inline(always)]
    fn text(block: &Block) -> Text {
        // SAFETY: the CPU has the features.
        unsafe { avx2::text(block) }
    }

    #[inline(always)]
    fn sgr(block: &Block) -> Sgr {
        // SAFETY: the CPU has the features.
        unsafe { avx2::sgr(block) }
    }

    #[inline(always)]
    fn utf8(block: &Block) -> Utf8 {
        // SAFETY: the CPU has the features.
        unsafe { avx2::utf8(block) }
    }
}

/// The byte classes with AVX2. Every function here enables what `scan_avx2` does, or it couldn't
/// be inlined into it.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    use super::{Block, ESC, Sgr, Text, Utf8};

    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    fn load(block: &Block) -> [__m256i; 2] {
        // SAFETY: the block is two times 32 bytes.
        unsafe {
            [
                _mm256_loadu_si256(block.as_ptr().cast()),
                _mm256_loadu_si256(block.as_ptr().add(32).cast()),
            ]
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    fn mask([low, high]: [__m256i; 2]) -> u64 {
        _mm256_movemask_epi8(low) as u32 as u64 | (_mm256_movemask_epi8(high) as u32 as u64) << 32
    }

    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    fn is([low, high]: [__m256i; 2], byte: u8) -> u64 {
        let byte = _mm256_set1_epi8(byte as i8);
        mask([_mm256_cmpeq_epi8(low, byte), _mm256_cmpeq_epi8(high, byte)])
    }

    /// Bytes `from` to `to`.
    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    fn within([low, high]: [__m256i; 2], from: u8, to: u8) -> u64 {
        let (from, span) = (_mm256_set1_epi8(from as i8), _mm256_set1_epi8((to - from) as i8));
        let (low, high) = (_mm256_sub_epi8(low, from), _mm256_sub_epi8(high, from));
        mask([
            _mm256_cmpeq_epi8(_mm256_min_epu8(low, span), low),
            _mm256_cmpeq_epi8(_mm256_min_epu8(high, span), high),
        ])
    }

    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    pub(super) fn text(block: &Block) -> Text {
        let v = load(block);
        Text {
            printable: within(v, 0x20, 0x7e),
            esc: is(v, ESC),
            cr: is(v, b'\r'),
            lf: is(v, b'\n'),
            // The mask is made of each byte's top bit.
            high: mask(v),
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    pub(super) fn sgr(block: &Block) -> Sgr {
        let v = load(block);
        Sgr {
            bracket: is(v, b'['),
            param: within(v, b'0', b'9') | is(v, b';'),
            m: is(v, b'm'),
            five: is(v, b'5'),
            eight: is(v, b'8'),
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
    pub(super) fn utf8(block: &Block) -> Utf8 {
        let v = load(block);
        Utf8 {
            tail: within(v, 0x80, 0xbf),
            narrow: within(v, 0xc3, 0xcb) | within(v, 0xd0, 0xd1) | is(v, 0xd3),
            wide: within(v, 0xe4, 0xe9),
            e4: is(v, 0xe4),
            late: within(v, 0xb8, 0xbf),
        }
    }
}

/// What the end of a block means for the start of the next one.
#[derive(Clone, Copy, Default)]
struct Carry {
    /// The block ended in ESC, or in ESC `[` (as the bits the shifts push out).
    after_esc: u64,
    params: u64,
    /// The block ended inside a sequence's parameters.
    in_params: bool,
    five: u64,
    after_cr: u64,
    /// Bytes of a character still to come.
    tail1: u64,
    tail2: u64,
    late: u64,
}

impl Carry {
    #[inline(always)]
    fn in_sequence(&self) -> bool {
        self.after_esc | self.params != 0 || self.in_params
    }

    #[inline(always)]
    fn in_character(&self) -> bool {
        self.tail1 | self.tail2 != 0
    }
}

/// `mask` moved up by `by` bits, with the bits the last block pushed out; pushes out its own.
#[inline(always)]
fn shift(mask: u64, by: u32, carry: &mut u64) -> u64 {
    let shifted = mask << by | *carry;
    *carry = mask >> (64 - by);
    shifted
}

#[inline(always)]
fn scan_blocks<C: Classify>(
    bytes: &[u8],
    rules: Rules,
    style: &mut Style,
    rows: &mut Vec<RawLine>,
) -> usize {
    let mut carry = Carry::default();
    // The line the scan is in: where it starts, the cells it has so far, whether it holds
    // anything the masks don't cover, and its last escape sequence.
    let mut start = 0;
    let mut cells = 0;
    let mut other = 0u64;
    let mut last_esc = None;
    // Everything up to here belongs to lines `scan_line` took.
    let mut done = 0;

    let mut base = 0;
    while base < bytes.len() {
        let mut last = [0; 64];
        let block: &Block = match bytes[base..].first_chunk() {
            Some(block) => block,
            // The zeros after the end aren't part of any line: there is no LF after them.
            None => {
                last[..bytes.len() - base].copy_from_slice(&bytes[base..]);
                &last
            },
        };

        let text = C::text(block);
        // What takes a cell, and what this scan understands.
        let mut visible = text.printable;
        let mut second_cells = 0;
        let mut known = text.printable | text.esc | text.cr | text.lf;
        let mut wrong = 0;

        if text.esc != 0 || carry.in_sequence() {
            let sgr = C::sgr(block);
            let after_esc = shift(text.esc, 1, &mut carry.after_esc);
            let params = shift(text.esc, 2, &mut carry.params);
            // Adding a bit at the start of a run of parameter bytes carries through the run and
            // sets the bit after it.
            let (sum, over) = params.overflowing_add(sgr.param);
            let (sum, over_in) = sum.overflowing_add(carry.in_params as u64);
            carry.in_params = over | over_in;
            let ends = sum & !sgr.param;
            let run = sgr.param & !sum;
            // Underline colors (58) need extra storage in the cell.
            let underline = run & sgr.eight & shift(run & sgr.five, 1, &mut carry.five);
            wrong |= after_esc & !sgr.bracket | ends & !sgr.m | underline;
            visible &= !(after_esc | run | ends);
        } else {
            carry.five = 0;
        }

        if text.high != 0 || carry.in_character() {
            let utf8 = C::utf8(block);
            let tail1 = shift(utf8.narrow | utf8.wide, 1, &mut carry.tail1);
            let tail2 = shift(utf8.wide, 2, &mut carry.tail2);
            let late = shift(utf8.e4, 1, &mut carry.late);
            wrong |= utf8.tail ^ (tail1 | tail2) | late & !utf8.late;
            known |= utf8.tail | utf8.narrow | utf8.wide;
            visible |= utf8.narrow | utf8.wide;
            second_cells = utf8.wide;
        }

        let after_cr = shift(text.cr, 1, &mut carry.after_cr);
        wrong |= after_cr ^ text.lf | !known;

        let mut ends = text.lf;
        let mut from = 0;
        while ends != 0 {
            let at = ends.trailing_zeros();
            ends &= ends - 1;
            // Bits `from` to `at`.
            let line = u64::MAX << from & u64::MAX >> (63 - at);
            from = at + 1;
            let lf = base + at as usize;
            if lf < done {
                continue;
            }

            cells += ((visible & line).count_ones() + (second_cells & line).count_ones()) as usize;
            other |= wrong & line;
            if text.esc & line != 0 {
                last_esc = Some(base + 63 - (text.esc & line).leading_zeros() as usize);
            }

            if other == 0 && cells <= rules.columns && lf - start <= u16::MAX as usize {
                let line = &bytes[start..lf - 1];
                let row = RawLine::new(start, line.len(), cells, style.fg, style.flags);
                if let Some(esc) = last_esc {
                    let sequence = &bytes[esc + 2..];
                    // Nearly every line ends in the default style.
                    if sequence[0] == b'm' || sequence[0] == b'0' && sequence[1] == b'm' {
                        *style = Style::DEFAULT;
                    } else {
                        let next = style_after(line, *style);
                        if !next.has_default_bg() {
                            return start;
                        }
                        *style = next;
                    }
                }
                rows.push(row);
                start = lf + 1;
            } else {
                match scan_line(bytes, start, rules, style, rows) {
                    Some(next) => {
                        start = next;
                        done = next;
                    },
                    None => return start,
                }
            }

            cells = 0;
            other = 0;
            last_esc = None;
            if rows.len() >= BATCH_ROWS {
                return start;
            }
        }

        if from < 64 {
            let line = u64::MAX << from;
            cells += ((visible & line).count_ones() + (second_cells & line).count_ones()) as usize;
            other |= wrong & line;
            if text.esc & line != 0 {
                last_esc = Some(base + 63 - (text.esc & line).leading_zeros() as usize);
            }
        }
        base += 64;
    }
    start
}

/// The end of a control sequence's parameters. `bytes[at]` is the first byte after `ESC [`.
#[inline]
fn params_end(bytes: &[u8], at: usize) -> Option<usize> {
    let params = bytes[at..].iter().position(|b| !(b.is_ascii_digit() || *b == b';'))?;
    Some(at + params)
}

/// The style after `line`, which holds no escape sequences but SGR.
fn style_after(line: &[u8], mut style: Style) -> Style {
    let mut at = 0;
    while let Some(esc) = line[at..].iter().position(|&b| b == ESC) {
        let params = at + esc + 2;
        let Some(end) = params_end(line, params) else { break };
        apply_sgr(&line[params..end], &mut style);
        at = end + 1;
    }
    style
}

/// Change `style` as `CSI params m` does. Returns `false`, and leaves the style half changed, if
/// it sets an underline color. Anything else unknown is skipped, as vte does.
#[inline]
fn apply_sgr(params: &[u8], style: &mut Style) -> bool {
    let mut list = [0u16; MAX_PARAMS];
    let mut count = 0;
    let mut value = 0u16;
    for &byte in params {
        if byte == b';' {
            list[count] = value;
            count += 1;
            value = 0;
            if count == MAX_PARAMS {
                return true;
            }
        } else {
            value = value.saturating_mul(10).saturating_add((byte - b'0') as u16);
        }
    }
    list[count] = value;

    let mut params = list[..=count].iter().copied();
    while let Some(param) = params.next() {
        match param {
            38 | 48 => {
                if let Some(color) = extended_color(&mut params) {
                    *(if param == 38 { &mut style.fg } else { &mut style.bg }) = color;
                }
            },
            58 => return false,
            _ => {
                apply_sgr_param(param, &mut style.fg, &mut style.bg, &mut style.flags);
            },
        }
    }
    true
}

/// The color after a 38 or 48, taking as many parameters as vte does, valid or not.
fn extended_color(params: &mut impl Iterator<Item = u16>) -> Option<Color> {
    let byte = |params: &mut dyn Iterator<Item = u16>| u8::try_from(params.next()?).ok();
    match params.next()? {
        2 => Some(Color::Spec(Rgb { r: byte(params)?, g: byte(params)?, b: byte(params)? })),
        5 => Some(Color::Indexed(byte(params)?)),
        _ => None,
    }
}

/// The character at the start of `bytes`, if it isn't ASCII, and how many bytes it has.
#[inline]
fn next_char(bytes: &[u8]) -> Option<(char, usize)> {
    let tail = |i: usize| bytes.get(i).filter(|&&b| b & 0xc0 == 0x80).map(|&b| (b & 0x3f) as u32);
    let first = *bytes.first()? as u32;
    let (code, len, least) = match first {
        0xc2..=0xdf => ((first & 0x1f) << 6 | tail(1)?, 2, 0x80),
        0xe0..=0xef => ((first & 0xf) << 12 | tail(1)? << 6 | tail(2)?, 3, 0x800),
        0xf0..=0xf4 => {
            ((first & 7) << 18 | tail(1)? << 12 | tail(2)? << 6 | tail(3)?, 4, 0x10000)
        },
        _ => return None,
    };
    // Neither overlong, a surrogate, nor past the last character.
    if code < least { None } else { char::from_u32(code).map(|c| (c, len)) }
}

/// How many cells `c` takes, if it isn't ASCII, as `Term::input` has it. `None` for characters
/// that take none: they change the cell before them, or do nothing.
#[inline]
fn cells_of(c: char) -> Option<usize> {
    match c {
        '\u{c0}'..='\u{2ff}' | '\u{400}'..='\u{482}' => Some(1),
        '\u{4e00}'..='\u{9fff}' => Some(2),
        _ => c.width().filter(|&width| width != 0),
    }
}

/// The printable ASCII at the start of `bytes`.
#[inline(always)]
fn ascii_run(bytes: &[u8]) -> usize {
    bytes.iter().position(|b| !(0x20..=0x7e).contains(b)).unwrap_or(bytes.len())
}

/// The column of the tab stop after `col`.
#[inline(always)]
fn next_tab(col: usize) -> usize {
    (col / INITIAL_TABSTOPS + 1) * INITIAL_TABSTOPS
}

/// Take the line at `start` one character at a time: it may wrap, and hold any characters that
/// take cells, tabs, and `CSI K`. Appends its rows and returns where the next line starts, or
/// returns `None` and changes nothing if it can't be kept as bytes.
fn scan_line(
    bytes: &[u8],
    start: usize,
    rules: Rules,
    style: &mut Style,
    rows: &mut Vec<RawLine>,
) -> Option<usize> {
    let kept = rows.len();
    let taken = scan_rows(bytes, start, rules, *style, rows);
    match taken {
        Some((next, after)) => {
            *style = after;
            Some(next)
        },
        None => {
            rows.truncate(kept);
            None
        },
    }
}

fn scan_rows(
    bytes: &[u8],
    start: usize,
    rules: Rules,
    mut style: Style,
    rows: &mut Vec<RawLine>,
) -> Option<(usize, Style)> {
    let columns = rules.columns;
    // The row the scan is in: where its bytes start and the style there, the cursor's column
    // (`columns` while the next character wraps) and the cells up to the last one written.
    let mut row_start = start;
    let mut row_style = style;
    let mut col = 0;
    let mut written = 0;
    let row = |bytes: Range<usize>, cells: usize, style: Style| {
        let short = bytes.len() <= u16::MAX as usize;
        short.then(|| RawLine::new(bytes.start, bytes.len(), cells, style.fg, style.flags))
    };

    let mut at = start;
    loop {
        let byte = *bytes.get(at)?;
        let (len, cells) = match byte {
            0x20..=0x7e => {
                // As much as fits in this row, or in the next one if this one is full.
                let room = if col == columns { columns } else { columns - col };
                let run = ascii_run(&bytes[at..bytes.len().min(at + room)]);
                (run, run)
            },
            ESC => {
                if bytes.get(at + 1) != Some(&b'[') {
                    return None;
                }
                let end = params_end(bytes, at + 2)?;
                let params = &bytes[at + 2..end];
                match bytes[end] {
                    b'm' if apply_sgr(params, &mut style) => {},
                    // The cells after the cursor are blank already.
                    b'K' if matches!(params, b"" | b"0") && style.has_default_bg() => {},
                    _ => return None,
                }
                at = end + 1;
                continue;
            },
            b'\r' => {
                if bytes.get(at + 1) != Some(&b'\n') || !style.has_default_bg() {
                    return None;
                }
                rows.push(row(row_start..at, written, row_style)?);
                return Some((at + 2, style));
            },
            b'\t' => {
                let next = next_tab(col);
                // At the last column, what follows overwrites the tab.
                if !rules.tabs || next + 1 >= columns {
                    return None;
                }
                written = col + 1;
                col = next;
                at += 1;
                continue;
            },
            0x80.. => {
                let (c, len) = next_char(&bytes[at..])?;
                (len, cells_of(c)?)
            },
            _ => return None,
        };

        if col == columns {
            if !rules.wrap || !style.has_default_bg() {
                return None;
            }
            rows.push(RawLine { wraps: true, ..row(row_start..at, columns, row_style)? });
            row_start = at;
            row_style = style;
            col = 0;
        }
        // A wide character that doesn't fit leaves a spacer behind.
        if col + cells > columns {
            return None;
        }
        col += cells;
        written = col;
        at += len;
    }
}

/// The last character `rows` print, which REP repeats.
pub(super) fn last_char(rows: &[RawLine], bytes: &[u8]) -> Option<char> {
    rows.iter().rev().filter(|row| row.cols > 0).find_map(|row| {
        let start = row.offset as usize;
        let mut last = None;
        each(&bytes[start..start + row.len as usize], |piece| match piece {
            Piece::Ascii(run) => last = run.last().map(|&b| b as char),
            Piece::Char(c) => last = Some(c),
            Piece::Tab | Piece::Sgr(_) => {},
        });
        last
    })
}

/// The character in the first cell of the row printed by `bytes`, which `scan` took.
#[inline]
pub(super) fn first_char(bytes: &[u8]) -> char {
    let mut at = 0;
    loop {
        match bytes.get(at) {
            Some(&ESC) => match params_end(bytes, at + 2) {
                Some(end) => at = end + 1,
                None => return ' ',
            },
            Some(&byte) if byte < 0x80 => return byte as char,
            Some(_) => return next_char(&bytes[at..]).map_or(' ', |(c, _)| c),
            None => return ' ',
        }
    }
}

/// Append the plain text of a raw line's `bytes` (which `scan` took) to `out`, stripping its
/// escape sequences without decoding into cells. Returns `false` (leaving `out` unchanged) if
/// the line contains a tab, which only the terminal's tab stops can lay out.
#[inline]
pub(super) fn append_text(bytes: &[u8], out: &mut String) -> bool {
    let saved = out.len();
    let len = bytes.len();
    // SAFETY: we only commit complete valid UTF-8 spans from `scan`-validated bytes (`>= 0x20`
    // outside `ESC [ ... m/K` and `\t`), and leave `buf`'s length at `saved` on bailout.
    let buf = unsafe { out.as_mut_vec() };
    buf.reserve(len);
    let mut dst = unsafe { buf.as_mut_ptr().add(saved) };
    let mut at = 0;
    while at < len {
        // SAFETY: `at < len` and `dst < buf.as_mut_ptr().add(saved + len)` since we write at
        // most one byte per input byte.
        let b = unsafe { *bytes.get_unchecked(at) };
        if b >= 0x20 {
            unsafe {
                *dst = b;
                dst = dst.add(1);
            }
            at += 1;
        } else if b == ESC {
            at += 2;
            while at < len {
                let p = unsafe { *bytes.get_unchecked(at) };
                if !(p.is_ascii_digit() || p == b';') {
                    break;
                }
                at += 1;
            }
            if at >= len {
                return false;
            }
            at += 1;
        } else {
            return false;
        }
    }
    // SAFETY: `written <= len`, so `saved + written <= buf.capacity()`, and all written bytes
    // are valid UTF-8.
    let written = unsafe { dst.offset_from(buf.as_ptr().add(saved)) as usize };
    unsafe { buf.set_len(saved + written) };
    true
}

/// Hand `each` the text of a raw line, which `scan` took, in pieces of one style, unless the line
/// contains a tab: then it returns `false`.
pub(super) fn runs(
    line: &RawLine,
    bytes: &[u8],
    mut each: impl FnMut(&str, Color, Color, Flags),
) -> bool {
    if bytes.contains(&b'\t') {
        return false;
    }
    let text = std::str::from_utf8(bytes).expect("scan only takes UTF-8");
    let mut style = Style { fg: line.fg, flags: line.flags, ..Style::DEFAULT };
    let mut at = 0;
    loop {
        let esc = text[at..].find(ESC as char).map(|run| at + run);
        let run = &text[at..esc.unwrap_or(text.len())];
        if !run.is_empty() {
            each(run, style.fg, style.bg, style.flags);
        }
        let Some(params) = esc.map(|esc| esc + 2) else { return true };
        let end = params_end(bytes, params).expect("scan only takes whole sequences");
        if bytes[end] == b'm' {
            apply_sgr(&bytes[params..end], &mut style);
        }
        at = end + 1;
    }
}

enum Piece<'a> {
    Ascii(&'a [u8]),
    Char(char),
    Tab,
    Sgr(&'a [u8]),
}

/// The pieces of a row that `scan` took.
#[inline(always)]
fn each(bytes: &[u8], mut piece: impl FnMut(Piece<'_>)) {
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        at += match byte {
            0x20..=0x7e => {
                let run = ascii_run(&bytes[at..]);
                piece(Piece::Ascii(&bytes[at..at + run]));
                run
            },
            ESC => {
                let Some(end) = params_end(bytes, at + 2) else { return };
                if bytes[end] == b'm' {
                    piece(Piece::Sgr(&bytes[at + 2..end]));
                }
                end + 1 - at
            },
            b'\t' => {
                piece(Piece::Tab);
                1
            },
            _ => {
                let Some((c, len)) = next_char(&bytes[at..]) else { return };
                piece(Piece::Char(c));
                len
            },
        };
    }
}

/// Make the cells of `line`, which `scan` took: what printing its `bytes` leaves in a blank row
/// of `columns` cells.
fn decode(line: &RawLine, bytes: &[u8], columns: usize, row: &mut Row<Cell>) {
    row.refill(columns, |cells| {
        cells.reserve_exact(line.cols as usize);
        let mut style = Style { fg: line.fg, flags: line.flags, ..Style::DEFAULT };
        let cell = |c: char, style: &Style, flags: Flags| Cell {
            c,
            fg: style.fg,
            bg: style.bg,
            flags: style.flags | flags,
            extra: None,
        };
        let mut col = 0;
        each(bytes, |piece| {
            // After a tab, the cells up to its stop are blank.
            if cells.len() < col && !matches!(piece, Piece::Sgr(_)) {
                cells.resize(col, Cell::default());
            }
            match piece {
                Piece::Sgr(params) => {
                    apply_sgr(params, &mut style);
                    return;
                },
                Piece::Ascii(run) => {
                    cells.extend(run.iter().map(|&b| cell(b as char, &style, Flags::empty())));
                },
                Piece::Char(c) if cells_of(c) == Some(2) => {
                    cells.push(cell(c, &style, Flags::WIDE_CHAR));
                    cells.push(cell(' ', &style, Flags::WIDE_CHAR_SPACER));
                },
                Piece::Char(c) => cells.push(cell(c, &style, Flags::empty())),
                Piece::Tab => {
                    cells.push(Cell { c: '\t', ..Cell::default() });
                    col = next_tab(col);
                    return;
                },
            }
            col = cells.len();
        });
        if line.wraps
            && let Some(last) = cells.last_mut()
        {
            last.flags.insert(Flags::WRAPLINE);
        }
    });
}

/// How many of its cells a row's bytes may take the memory of: more isn't worth making them
/// again, as for a picture drawn in 24-bit colors.
const PACKED_MAX: usize = 2;

/// The attributes `CSI m` can set on a raw line, and the parameters that do.
const SGR_FLAGS: [(Flags, u8); 7] = [
    (Flags::BOLD, b'1'),
    (Flags::DIM, b'2'),
    (Flags::ITALIC, b'3'),
    (Flags::UNDERLINE, b'4'),
    (Flags::INVERSE, b'7'),
    (Flags::HIDDEN, b'8'),
    (Flags::STRIKEOUT, b'9'),
];

/// The opposite of [`decode`]: append to `out` bytes that it makes the cells of `row` from, and
/// return the line they are. `None` if the row holds something no raw line does (hyperlinks,
/// combining characters, colored or curly underlines, half a wide character), or if the bytes
/// wouldn't be much smaller.
fn encode(row: &Row<Cell>, out: &mut Vec<u8>) -> Option<RawLine> {
    let columns = row.len();
    let cells = row.cells();
    let blank = Cell::default();
    // Every cell past `occ` equals the last one, so most rows' blank ends aren't looked at.
    let end = match cells.last() {
        Some(last) if *last == blank => row.occ.min(cells.len()),
        _ => cells.len(),
    };
    let cells = &cells[..cells[..end].iter().rposition(|cell| *cell != blank).map_or(0, |i| i + 1)];
    let most = cells.len() * size_of::<Cell>() / PACKED_MAX;

    let style_of = |cell: &Cell| Style {
        fg: cell.fg,
        bg: cell.bg,
        flags: cell.flags - (Flags::WRAPLINE | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER),
    };
    // The line starts in its first cell's style, but for the background.
    let first = cells.first().map_or(Style::DEFAULT, style_of);
    let start = Style { bg: Style::DEFAULT.bg, ..first };
    if !start.flags.difference(sgr_flags()).is_empty() {
        return None;
    }
    let mut style = start;
    let mut col = 0;
    while let Some(cell) = cells.get(col) {
        // Only the last column's cell says that the line goes on, and `decode` sets it there.
        let misplaced = |col: usize, cell: &Cell| cell.flags.contains(Flags::WRAPLINE) && col + 1 != columns;
        if cell.extra.is_some() || misplaced(col, cell) || out.len() > most {
            return None;
        }
        if cell.c == '\t' {
            // As `decode` has it: a cell without a style, then blank ones to the next tab stop.
            let next = next_tab(col).min(cells.len());
            let plain = style_of(cell) == Style::DEFAULT && cell.flags.is_empty();
            if !plain || cells[col + 1..next].iter().any(|cell| *cell != blank) {
                return None;
            }
            out.push(b'\t');
            col = next;
            continue;
        }
        let next = style_of(cell);
        if next != style {
            push_sgr(&style, &next, out)?;
            style = next;
        }
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let width = if cell.c.is_ascii() {
            (0x20..0x7f).contains(&(cell.c as u32)).then_some(1)
        } else {
            cells_of(cell.c)
        };
        if width != Some(1 + wide as usize) || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            return None;
        }
        if wide {
            let spacer = cells.get(col + 1)?;
            let flags = spacer.flags - Flags::WRAPLINE;
            if spacer.c != ' '
                || spacer.extra.is_some()
                || misplaced(col + 1, spacer)
                || style_of(spacer) != style
                || flags != style.flags | Flags::WIDE_CHAR_SPACER
            {
                return None;
            }
        }
        out.extend_from_slice(cell.c.encode_utf8(&mut [0; 4]).as_bytes());
        col += 1 + wide as usize;
    }
    let wraps = cells.len() == columns && cells[columns - 1].flags.contains(Flags::WRAPLINE);
    let short = out.len() <= most.min(u16::MAX as usize) && cells.len() <= u16::MAX as usize;
    short.then(|| RawLine { wraps, ..RawLine::new(0, out.len(), cells.len(), start.fg, start.flags) })
}

/// See [`crate::grid::raw::Rewrap`]. The rows are those `Grid::resize` makes of the cells, which
/// it leaves for lines with tabs or wide characters, and for those that would start a row with a
/// background or whose rows don't go on in the style the one before ended in.
fn rewrap(bytes: &[u8], lines: &[RawLine], old: usize, columns: usize, rows: &mut Vec<RawLine>) -> bool {
    let style_at = |line: &RawLine| Style { fg: line.fg, flags: line.flags, ..Style::DEFAULT };
    let mut style = style_at(&lines[0]);
    let mut row_style = style;
    let (mut row_start, mut col) = (0, 0);
    // Cells of the last row up to its last one that isn't blank.
    let mut content = 0;
    let mut styled_end = false;
    let row = |bytes: Range<usize>, cells: usize, style: Style, wraps: bool| {
        let short = bytes.len() <= u16::MAX as usize;
        short.then(|| RawLine {
            wraps,
            ..RawLine::new(bytes.start, bytes.len(), cells, style.fg, style.flags)
        })
    };
    let mut at = 0;
    for (i, line) in lines.iter().enumerate() {
        if style != style_at(line) {
            return false;
        }
        let last = i + 1 == lines.len();
        let end = at + line.len as usize;
        let mut cells = 0;
        while at < end {
            let len = match bytes[at] {
                0x20..=0x7e if col < columns => ascii_run(&bytes[at..end.min(at + columns - col)]),
                0x20..=0x7e => 0,
                ESC => {
                    let Some(params) = params_end(bytes, at + 2) else { return false };
                    if bytes[params] == b'm' {
                        apply_sgr(&bytes[at + 2..params], &mut style);
                    }
                    at = params + 1;
                    continue;
                },
                0x80.. => match next_char(&bytes[at..end]) {
                    Some((c, _)) if cells_of(c) != Some(1) => return false,
                    Some(_) if col == columns => 0,
                    Some((_, len)) => len,
                    None => return false,
                },
                _ => return false,
            };
            // The next character goes on in a new row.
            if len == 0 {
                if !style.has_default_bg() {
                    return false;
                }
                let Some(row) = row(row_start..at, columns, row_style, true) else { return false };
                rows.push(row);
                (row_start, row_style, col) = (at, style, 0);
                continue;
            }
            let text = &bytes[at..at + len];
            let run = if text[0] < 0x80 { len } else { 1 };
            if last && let Some(kept) = text.iter().rposition(|&b| b != b' ') {
                content = cells + kept.min(run - 1) + 1;
            }
            // Blanks at the end of the line in another style may or may not wrap.
            let blank = Cell { fg: style.fg, bg: style.bg, flags: style.flags, ..Cell::default() };
            styled_end = if last && text[len - 1] == b' ' { blank != Cell::default() } else { false };
            cells += run;
            col += run;
            at += len;
        }
    }
    if styled_end {
        return false;
    }
    let Some(line_end) = row(row_start..at, col, row_style, false) else { return false };
    rows.push(line_end);

    // Empty cells at the end of the line don't wrap, but its last row stays one of its own if the
    // others fill theirs.
    let full = (lines.len() - 1) * old;
    let count = full / columns + (full % columns + content).div_ceil(columns).max(1);
    let rows_so_far = rows.len();
    rows.truncate(count);
    if let Some(last) = rows.last_mut() {
        last.wraps = rows_so_far < count;
    }
    if rows_so_far < count {
        rows.push(RawLine::new(at, 0, 0, Style::DEFAULT.fg, Style::DEFAULT.flags));
    }
    true
}

const fn sgr_flags() -> Flags {
    Flags::BOLD
        .union(Flags::DIM)
        .union(Flags::ITALIC)
        .union(Flags::UNDERLINE)
        .union(Flags::INVERSE)
        .union(Flags::HIDDEN)
        .union(Flags::STRIKEOUT)
}

/// Append the SGR sequence that changes the style `from` to `to`, or return `None` if none does.
fn push_sgr(from: &Style, to: &Style, out: &mut Vec<u8>) -> Option<()> {
    out.extend_from_slice(b"\x1b[");
    // Going back to the default is shortest with a reset, and so is taking attributes away.
    let gone = |from: Color, to: Color, default: Color| from != default && to == default;
    let mut base = *from;
    if gone(from.fg, to.fg, Style::DEFAULT.fg)
        || gone(from.bg, to.bg, Style::DEFAULT.bg)
        || !to.flags.contains(from.flags)
    {
        // Nothing after it is a reset too.
        base = Style::DEFAULT;
        if *to != base {
            out.extend_from_slice(b"0;");
        }
    }
    let added = to.flags - base.flags;
    if !added.difference(sgr_flags()).is_empty() {
        return None;
    }
    for (flag, param) in SGR_FLAGS {
        if added.contains(flag) {
            out.extend_from_slice(&[param, b';']);
        }
    }
    if to.fg != base.fg {
        push_color(to.fg, 30, out)?;
    }
    if to.bg != base.bg {
        push_color(to.bg, 40, out)?;
    }
    // In place of the last semicolon.
    match out.last_mut() {
        Some(last) if *last == b';' => *last = b'm',
        _ => out.push(b'm'),
    }
    Some(())
}

/// Append the SGR parameters for `color`, each with a semicolon after it. `base` is 30 for text
/// and 40 for the background.
fn push_color(color: Color, base: u8, out: &mut Vec<u8>) -> Option<()> {
    match color {
        Color::Named(name) => match name as usize {
            n @ 0..=7 => push_param(base + n as u8, out),
            n @ 8..=15 => push_param(base + 60 + n as u8 - 8, out),
            _ => return None,
        },
        Color::Indexed(index) => {
            [base + 8, 5, index].iter().for_each(|&param| push_param(param, out));
        },
        Color::Spec(Rgb { r, g, b }) => {
            [base + 8, 2, r, g, b].iter().for_each(|&param| push_param(param, out));
        },
    }
    Some(())
}

fn push_param(param: u8, out: &mut Vec<u8>) {
    if param >= 100 {
        out.push(b'0' + param / 100);
    }
    if param >= 10 {
        out.push(b'0' + param / 10 % 10);
    }
    out.extend_from_slice(&[b'0' + param % 10, b';']);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_the_masks_count_are_as_wide_as_they_say() {
        for lead in (0..=u8::MAX).filter(|&b| is_narrow_lead(b)) {
            for tail in 0x80..=0xbf {
                let (c, len) = next_char(&[lead, tail]).unwrap();
                assert_eq!((c.width(), len), (Some(1), 2), "{c:?}");
            }
        }
        for c in '\u{4e00}'..='\u{9fff}' {
            assert_eq!(c.width(), Some(2), "{c:?}");
        }
        for c in ('\u{80}'..=char::MAX).filter(|c| cells_of(*c).is_some()) {
            assert_eq!(c.width(), cells_of(c), "{c:?}");
        }
    }

    #[test]
    fn characters_decode_as_std_does() {
        for c in '\u{80}'..=char::MAX {
            let mut bytes = [0; 4];
            let len = c.encode_utf8(&mut bytes).len();
            assert_eq!(next_char(&bytes), Some((c, len)));
            assert_eq!(next_char(&bytes[..len - 1]), None);
        }
        for bytes in [&b"\xc0\x80"[..], b"\xe0\x80\x80", b"\xed\xa0\x80", b"\xf4\x90\x80\x80", b"\xff"] {
            assert_eq!(next_char(bytes), None, "{bytes:x?}");
        }
    }

    /// Both ways to classify find the same rows, wherever the blocks fall.
    #[test]
    fn every_classifier_finds_the_same_rows() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let pieces = [
            "a", "hello world", "\x1b[0m", "\x1b[m", "\x1b[31m", "\x1b[38;5;99m", "\x1b[48;2;1;2;3m", "\x1b[49m",
            "\x1b[58;5;3m", "\x1b[K", "\x1b[", "\x1b", "\r\n", "\r\n", "\r\n", "\r", "\n", "\t", "é", "Ж", "中", "一",
            "→", "\u{301}", "\u{4dc0}", "\x7f", "\x07", "1234567890;5m", "\x1b[1;2;3;4;5;6;7;8;9m", "\u{1f600}",
        ];
        for case in 0..20_000 {
            let mut bytes = Vec::new();
            for _ in 0..below(40) {
                bytes.extend_from_slice(pieces[below(pieces.len())].as_bytes());
            }
            if case % 7 == 0 && !bytes.is_empty() {
                let at = below(bytes.len());
                bytes[at] = below(256) as u8;
            }
            let rules = Rules { columns: 2 + below(60), wrap: below(4) != 0, tabs: below(4) != 0 };
            let run = |scan: &dyn Fn(&mut Style, &mut Vec<RawLine>) -> usize| {
                let (mut style, mut rows) = (Style::DEFAULT, Vec::new());
                let taken = scan(&mut style, &mut rows);
                (taken, style, format!("{rows:?}"))
            };
            let found = run(&|style, rows| scan(&bytes, rules, style, rows));
            let portable = run(&|style, rows| scan_blocks::<Portable>(&bytes, rules, style, rows));
            let slow = run(&|style, rows| {
                let mut at = 0;
                while let Some(next) = scan_line(&bytes, at, rules, style, rows) {
                    at = next;
                }
                at
            });
            let context = format!("{rules:?} {:?}", String::from_utf8_lossy(&bytes));
            assert_eq!(found, portable, "{context}");
            assert_eq!(found, slow, "{context}");
        }
    }
}
