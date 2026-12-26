//! Laying out the terminal grid for painting: a snapshot of the cells taken under the lock,
//! rows shaped into glyphs with caches that survive frames, links and highlights under the
//! pointer, and box-drawing primitives.

use super::*;

/// One cell copied out of the grid, so text layout runs without holding the terminal lock
/// (the parser keeps reading output meanwhile).
pub(super) struct SnapCell {
    col: u16,
    flags: Flags,
    c: char,
    /// Zero-width characters on this cell (combining accents, variation selectors, ZWJ): where
    /// they are in the `Snapshot`'s `extras`.
    extra: Range<u32>,
    fg: Rgb,
    bg: Rgb,
    underline: Option<Rgb>,
    selected: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct CursorSnap {
    row: i32,
    col: usize,
    shape: CursorShape,
    wide: bool,
    color: Rgb,
}

/// Vertical text positions within a terminal row, shared by glyphs and decorations.
pub(super) struct RowTextMetrics {
    pub(super) baseline: Pixels,
    pub(super) underline_y: Pixels,
    pub(super) strike_y: Pixels,
}

impl RowTextMetrics {
    pub(super) fn new(line_h: Pixels, ascent: Pixels, descent: Pixels) -> Self {
        // GPUI's Windows backend returns a signed descent below the baseline.
        // Row layout needs its magnitude, otherwise text shifts down relative
        // to the cell backgrounds and cursor, and underlines move above it.
        let descent = descent.abs();
        let padding_top = (line_h - ascent - descent) / 2.;
        Self {
            baseline: padding_top + ascent,
            underline_y: padding_top + ascent + descent * 0.618,
            strike_y: padding_top + ascent * 0.65,
        }
    }
}

/// Everything a row needs to be laid out, shared by all rows of a frame.
struct RowContext<'a> {
    shaper: &'a dyn Shaper,
    /// Regular, bold, italic, bold italic.
    fonts: &'a [gpui::Font; 4],
    font_size: Pixels,
    origin: gpui::Point<Pixels>,
    cell_w: Pixels,
    line_h: Pixels,
    scale: f32,
    /// From the top of a row: the text baseline, underline and strikethrough.
    baseline: Pixels,
    underline_y: Pixels,
    strike_y: Pixels,
    /// Cells in a row; the snapshot leaves out the blank ones at its end.
    columns: usize,
    highlighter: Option<&'a highlight::Highlighter>,
    dark: bool,
    default_bg: Rgb,
    selection: Hsla,
    selection_foreground: Rgb,
    /// The current search match's cells, (row, columns), and the color of its text: it sits
    /// on a solid accent background (see `search_colors`).
    current_match: &'a [(i32, Range<usize>)],
    match_foreground: Rgb,
    cursor: Option<CursorSnap>,
    focused: bool,
}

/// Buffers `layout_row` reuses from row to row, so a frame does not allocate per row.
#[derive(Default)]
struct RowScratch {
    /// The row's text, for highlight rules.
    text: String,
    /// Spans produced by highlight rules on a cache miss, reused across rows.
    spans: Vec<StyledSpan>,
    /// (first column, end column, color)
    backgrounds: Vec<(usize, usize, Rgb)>,
    selected: Vec<(usize, usize)>,
    prims: Vec<Prim>,
}

pub(super) use crate::highlight::StyledSpan;

/// Row texts a generation of the highlight cache grows to before it ages (see `Generations`):
/// several screens, shared across terminal views.
pub(super) const HIGHLIGHT_GENERATION: usize = 1024;

/// What the highlight rules make of a row's text, worked out once per text. Output scrolling
/// the screen damages every row, so each frame lays out every row again; without this, every
/// rule ran on every row each frame although only the rows that came in were new.
#[derive(Default)]
pub(super) struct HighlightCache {
    /// The rules and the background (dark or not) the entries were worked out for.
    key: Option<(ByAddress<highlight::Highlighter>, bool)>,
    /// `None` means no rule matched; `Some` holds the non-empty sorted spans.
    pub(super) rows: Generations<Box<str>, Option<Rc<[StyledSpan]>>>,
    #[cfg(test)]
    pub(super) scans: usize,
}

impl HighlightCache {
    /// Start a frame highlighted by `highlighter` on a dark or light background: forget
    /// everything if either changed, and keep the cache bounded.
    pub(super) fn prepare(&mut self, highlighter: &Arc<highlight::Highlighter>, dark: bool) {
        if !self.key.as_ref().is_some_and(|(h, d)| Arc::ptr_eq(&h.0, highlighter) && *d == dark) {
            self.key = Some((ByAddress(highlighter.clone()), dark));
            self.rows.clear();
        }
        self.rows.age(HIGHLIGHT_GENERATION);
    }

    /// The colored spans of `text`, from `work_out` if it isn't cached.
    #[cfg(test)]
    pub(super) fn spans(&mut self, text: &str, work_out: impl FnOnce() -> Box<[StyledSpan]>) -> &[StyledSpan] {
        let Generations { current, previous } = &mut self.rows;
        if !current.contains_key(text) {
            // Promote existing `Box<str>` key from `previous` without reallocating it.
            let (key, spans) = previous.remove_entry(text).unwrap_or_else(|| {
                self.scans += 1;
                let spans = work_out();
                (text.into(), (!spans.is_empty()).then(|| Rc::from(spans.as_ref())))
            });
            current.insert(key, spans);
        }
        current[text].as_deref().unwrap_or(&[])
    }

    /// Single-lookup cached spans for `text`, running `work_out` into `buf` only on a miss.
    fn spans_for(
        &mut self,
        text: &str,
        buf: &mut Vec<StyledSpan>,
        work_out: impl FnOnce(&mut Vec<StyledSpan>) -> bool,
    ) -> Option<Rc<[StyledSpan]>> {
        let Generations { current, previous } = &mut self.rows;
        if let Some(spans) = current.get(text) {
            return spans.clone();
        }
        // Promote existing `Box<str>` key from `previous` without reallocating it.
        let (key, spans) = previous.remove_entry(text).unwrap_or_else(|| {
            #[cfg(test)]
            { self.scans += 1; }
            (text.into(), work_out(buf).then(|| Rc::from(buf.as_slice())))
        });
        current.insert(key, spans.clone());
        spans
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct GlyphPaint {
    pub(super) origin: gpui::Point<Pixels>,
    pub(super) font_id: gpui::FontId,
    pub(super) id: gpui::GlyphId,
    pub(super) color: Hsla,
    pub(super) emoji: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DecorationKind {
    Underline,
    Double,
    Curly,
    Strike,
}

#[derive(Debug, PartialEq)]
pub(super) struct Decoration {
    pub(super) kind: DecorationKind,
    pub(super) x0: Pixels,
    pub(super) x1: Pixels,
    pub(super) y: Pixels,
    pub(super) color: Hsla,
}

/// One row of the grid laid out, ready to paint. Rows are kept from frame to frame in
/// `GridCache`, their buffers reused.
#[derive(Default, Debug, PartialEq)]
pub(super) struct RowPaint {
    /// Backgrounds, selection and the block cursor, under the text.
    pub(super) rects: Vec<(Bounds<Pixels>, Hsla)>,
    /// Box drawing and block elements.
    pub(super) prims: Vec<(Prim, Hsla)>,
    pub(super) glyphs: Vec<GlyphPaint>,
    pub(super) decorations: Vec<Decoration>,
    /// Bar and underline cursors, over the text.
    pub(super) cursor_bars: Vec<(Bounds<Pixels>, Hsla)>,
    pub(super) cursor_outline: Option<(Bounds<Pixels>, Hsla)>,
}

impl RowPaint {
    fn clear(&mut self) {
        self.rects.clear();
        self.prims.clear();
        self.glyphs.clear();
        self.decorations.clear();
        self.cursor_bars.clear();
        self.cursor_outline = None;
    }
}

/// How Scrollback Search marks its matches in the output, from the Theme's accent.
pub(super) struct SearchColors {
    /// The current match's background, and the color of its text on it.
    pub(super) current: Hsla,
    pub(super) current_text: Rgb,
    /// Every other match: a tint light enough that colored text stays readable on it (a
    /// heavier one turns a dark terminal mid-gray, where red, blue and magenta all but vanish),
    /// and an edge that makes it easy to spot.
    pub(super) other: Hsla,
    pub(super) other_edge: Hsla,
}

pub(super) fn search_colors(app: crate::theme::AppPalette) -> SearchColors {
    let text = crate::theme::packed(app.on_brand);
    SearchColors {
        current: Hsla { a: 1., ..app.brand },
        current_text: Rgb { r: (text >> 16) as u8, g: (text >> 8) as u8, b: text as u8 },
        other: Hsla { a: if app.dark { 0.15 } else { 0.25 }, ..app.brand },
        other_edge: Hsla { a: if app.dark { 0.7 } else { 1. }, ..app.brand },
    }
}

/// What a frame draws besides the rows (which `GridCache` holds).
#[derive(Default)]
pub(super) struct Frame {
    /// The row of the Command Mark jumped to, lit under everything.
    pub(super) flash: Option<(Bounds<Pixels>, Hsla)>,
    /// Search matches: over the cells' backgrounds and the selection, under the text.
    pub(super) matches: Vec<(Bounds<Pixels>, Hsla)>,
    /// The edges of the search matches other than the current one, over the text.
    pub(super) outlines: Vec<(Bounds<Pixels>, Hsla)>,
    /// What the IME is composing, over the cursor: its area, text and background.
    pub(super) preedit: Option<(Bounds<Pixels>, ShapedLine, Hsla)>,
    /// The hovered link's underline: where each row of it starts, and how wide it is.
    pub(super) links: Vec<(gpui::Point<Pixels>, Pixels)>,
    pub(super) link_color: Hsla,
    pub(super) font_size: Pixels,
    pub(super) line_h: Pixels,
}

/// Lay out one row: merged background runs, glyphs placed on their cells, procedurally
/// drawn line art, underlines and the cursor.
///
/// Glyphs are put on the grid one cell at a time instead of trusting the shaper's advances:
/// a character from a fallback font (CJK, emoji, symbols, Nerd Font icons) has its own
/// width, and would shift everything after it on the line out of its column.
#[allow(clippy::too_many_arguments)]
fn layout_row(
    cells: &[SnapCell],
    extras: &[char],
    row: i32,
    input: Option<InputRow>,
    ctx: &RowContext,
    glyphs: &mut GlyphCache,
    highlights: &mut HighlightCache,
    frame: &mut RowPaint,
    scratch: &mut RowScratch,
) {
    // `prims` are snapped to device pixels at their absolute screen `y`; everything else in
    // `RowPaint` is stored row-relative (`y = 0` at row top) so shifted rows can be reused on
    // scroll without re-laying them out (the paint pass adds `bounds.origin.y + line_h * row`).
    let abs_y = ctx.origin.y + ctx.line_h * row as f32;
    let col_x = |col: usize| ctx.origin.x + ctx.cell_w * col as f32;
    let cell_width = |cell: &SnapCell| if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
    let extra = |cell: &SnapCell| &extras[cell.extra.start as usize..cell.extra.end as usize];

    let RowScratch { text, spans: scratch_spans, backgrounds, selected, prims } = scratch;
    backgrounds.clear();
    selected.clear();
    // Highlight rules match on the row's text; build it only when there are rules and cells.
    // What the user typed is left as the shell shows it.
    let cached_spans = ctx
        .highlighter
        .filter(|_| !cells.is_empty() && input != Some(InputRow::All))
        .and_then(|h| {
            text.clear();
            text.reserve(ctx.columns);
            for cell in cells {
                text.push(cell.c);
                if !cell.extra.is_empty() {
                    text.extend(extra(cell).iter());
                }
            }
            // Rules see the whole row, however much of its blank end was copied: that changes
            // with the cursor and the selection, and `$` or `\s` would match differently.
            let copied = cells.last().map_or(0, |cell| cell.col as usize + cell_width(cell));
            text.extend(std::iter::repeat_n(' ', ctx.columns.saturating_sub(copied)));
            // On a command line, rules see only the prompt, so the command can't color it.
            let end = match input {
                Some(InputRow::AfterPrompt) => crate::marks::prompt_end(text).unwrap_or(text.len()),
                _ => text.len(),
            };
            highlights.spans_for(&text[..end], scratch_spans, |buf| {
                h.spans_for_background_into(&text[..end], ctx.dark, buf)
            })
        });
    let spans = cached_spans.as_deref().unwrap_or(&[]);
    let mut span_idx = 0usize;
    let mut byte = 0usize;

    let cursor_here = ctx.cursor.filter(|k| k.row == row);
    let block_cursor = ctx.focused && cursor_here.is_some_and(|k| k.shape == CursorShape::Block);
    let current_match = ctx.current_match.iter().find(|(r, _)| *r == row).map(|(_, cols)| cols);

    // The last foreground converted: neighboring cells nearly always share it, and the
    // conversion to HSL is float work for every cell of every row laid out.
    let mut last_fg: Option<(Rgb, Hsla)> = None;
    for cell in cells {
        let col = cell.col as usize;
        let rule = if !spans.is_empty() {
            let start_byte = byte;
            byte += cell.c.len_utf8();
            if !cell.extra.is_empty() {
                for &ch in extra(cell) {
                    byte += ch.len_utf8();
                }
            }
            while span_idx < spans.len() && (spans[span_idx].end as usize) <= start_byte {
                span_idx += 1;
            }
            spans.get(span_idx).filter(|s| (s.start as usize) <= start_byte).map(|s| s.style)
        } else {
            None
        };
        let (mut fg, mut bg) = (cell.fg, cell.bg);
        let mut bold = cell.flags.contains(Flags::BOLD);
        if let Some(rule) = rule {
            if let Some(c) = rule.fg {
                fg = Rgb { r: c.r, g: c.g, b: c.b };
            }
            if let Some(c) = rule.bg {
                bg = Rgb { r: c.r, g: c.g, b: c.b };
            }
            bold |= rule.bold;
        }
        if cell.selected { fg = ctx.selection_foreground; }
        let in_current_match = current_match.is_some_and(|cols| cols.contains(&col));
        if in_current_match { fg = ctx.match_foreground; }
        let width = cell_width(cell);
        if block_cursor && cursor_here.is_some_and(|k| k.col == col) {
            fg = bg;
            bg = cursor_here.map_or(bg, |k| k.color);
        }
        if bg != ctx.default_bg {
            match backgrounds.last_mut() {
                Some((_, end, color)) if *end == col && *color == bg => *end += width,
                _ => backgrounds.push((col, col + width, bg)),
            }
        }
        if cell.selected {
            match selected.last_mut() {
                Some((_, end)) if *end == col => *end += width,
                _ => selected.push((col, col + width)),
            }
        }

        let has_deco = cell.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
        if cell.c == ' ' && cell.extra.is_empty() && !has_deco {
            continue;
        }

        let mut color = match last_fg {
            Some((rgb, hsla)) if rgb == fg => hsla,
            _ => {
                let hsla = rgb_to_hsla(fg);
                last_fg = Some((fg, hsla));
                hsla
            }
        };
        if cell.flags.contains(Flags::DIM) && !cell.selected && !in_current_match {
            color.a *= 0.66;
        }

        let x = col_x(col);
        let mut drawn = false;
        if matches!(cell.c, '\u{2500}'..='\u{259f}' | '\u{e0b0}'..='\u{e0b3}') {
            let geometry = box_drawing::Cell {
                x: f32::from(x),
                y: f32::from(abs_y),
                w: f32::from(ctx.cell_w) * width as f32,
                h: f32::from(ctx.line_h),
                scale: ctx.scale,
            };
            drawn = box_drawing::draw(cell.c, geometry, prims);
            frame.prims.extend(prims.drain(..).map(|p| (p, color)));
        }
        if !drawn && (cell.c != ' ' || !cell.extra.is_empty()) {
            let style = bold as usize + 2 * cell.flags.contains(Flags::ITALIC) as usize;
            for g in glyphs.get(ctx, style, cell.c, extra(cell)) {
                frame.glyphs.push(GlyphPaint {
                    origin: point(x + g.x, ctx.baseline + g.y),
                    font_id: g.font_id,
                    id: g.id,
                    color,
                    emoji: g.emoji,
                });
            }
        }

        if has_deco {
            let underline = if cell.flags.contains(Flags::UNDERCURL) {
                Some(DecorationKind::Curly)
            } else if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                Some(DecorationKind::Double)
            } else if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                Some(DecorationKind::Underline)
            } else {
                None
            };
            let strike = cell.flags.contains(Flags::STRIKEOUT).then_some(DecorationKind::Strike);
            for (kind, color) in [
                (underline, cell.underline.map_or(color, rgb_to_hsla)),
                (strike, color),
            ] {
                let Some(kind) = kind else { continue };
                let (x0, x1) = (x, col_x(col + width));
                let dy = if kind == DecorationKind::Strike { ctx.strike_y } else { ctx.underline_y };
                match frame.decorations.last_mut() {
                    Some(d) if d.kind == kind && d.color == color && d.y == dy && d.x1 == x0 => d.x1 = x1,
                    _ => frame.decorations.push(Decoration { kind, x0, x1, y: dy, color }),
                }
            }
        }
    }

    for &(start, end, color) in backgrounds.iter() {
        let bounds = Bounds::new(point(col_x(start), px(0.)), size(ctx.cell_w * (end - start) as f32, ctx.line_h));
        frame.rects.push((bounds, rgb_to_hsla(color)));
    }
    for &(start, end) in selected.iter() {
        let bounds = Bounds::new(point(col_x(start), px(0.)), size(ctx.cell_w * (end - start) as f32, ctx.line_h));
        frame.rects.push((bounds, ctx.selection));
    }

    if let Some(k) = cursor_here {
        let width = ctx.cell_w * if k.wide { 2. } else { 1. };
        let bounds = Bounds::new(point(col_x(k.col), px(0.)), size(width, ctx.line_h));
        let color = rgb_to_hsla(k.color);
        let bar = px((2. * ctx.scale).round().max(1.) / ctx.scale);
        match k.shape {
            CursorShape::Block if !ctx.focused => frame.cursor_outline = Some((bounds, color)),
            CursorShape::Block => {} // drawn as the cell's background above
            CursorShape::HollowBlock => frame.cursor_outline = Some((bounds, color)),
            CursorShape::Beam => frame.cursor_bars.push((Bounds::new(bounds.origin, size(bar, ctx.line_h)), color)),
            CursorShape::Underline => frame.cursor_bars.push((
                Bounds::new(point(bounds.origin.x, ctx.line_h - bar), size(width, bar)),
                color,
            )),
            CursorShape::Hidden => {}
        }
    }
}

/// The cells on screen, copied out of the terminal.
#[derive(Default)]
pub(super) struct Snapshot {
    /// A row at a time, from the left.
    pub(super) cells: Vec<SnapCell>,
    /// The zero-width characters of all cells (see `SnapCell::extra`).
    extras: Vec<char>,
    /// Each copied row's view row, range in `cells`, and whether it is part of a command line.
    pub(super) rows: Vec<(i32, Range<usize>, Option<InputRow>)>,
}

/// How much of a row is a command the user typed, which highlight rules leave alone: the
/// line at the cursor and lines entered earlier (Command Marks), after their prompt.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum InputRow {
    /// The first row of the line: what follows the prompt.
    AfterPrompt,
    /// A row the line wrapped onto: all of it.
    All,
}

type RowDigest = (u64, u64);

const DIGEST_FLAGS: Flags = Flags::BOLD
    .union(Flags::ITALIC)
    .union(Flags::DIM)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::STRIKEOUT)
    .union(Flags::WIDE_CHAR)
    .union(Flags::WIDE_CHAR_SPACER);

#[inline]
fn is_trivially_blank(cell: &alacritty_terminal::term::cell::Cell) -> bool {
    cell.c == ' '
        && cell.extra.is_none()
        && cell.bg == Color::Named(NamedColor::Background)
        && !cell.flags.intersects(
            Flags::INVERSE
                | Flags::ALL_UNDERLINES
                | Flags::STRIKEOUT
                | Flags::WIDE_CHAR
                | Flags::WIDE_CHAR_SPACER,
        )
}

#[inline]
fn pack_color(c: Color) -> u64 {
    match c {
        Color::Spec(rgb) => (rgb.r as u64) << 16 | (rgb.g as u64) << 8 | rgb.b as u64,
        Color::Named(n) => (1 << 24) | n as u64,
        Color::Indexed(i) => (2 << 24) | i as u64,
    }
}

#[inline]
fn digest_init(input: Option<InputRow>, trim_len: usize) -> RowDigest {
    let tag = match input {
        None => 0u64,
        Some(InputRow::AfterPrompt) => 1,
        Some(InputRow::All) => 2,
    };
    let h1 = (0xcbf2_9ce4_8422_2325u64 ^ tag).wrapping_mul(0x0000_0100_0000_01b3);
    let h2 = (0x9e37_79b9_7f4a_7c15u64 ^ (trim_len as u64)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (h1, h2)
}

#[inline]
fn digest_cell(
    h1: &mut u64,
    h2: &mut u64,
    col: usize,
    cell: &alacritty_terminal::term::cell::Cell,
    can_trim: bool,
) {
    if can_trim && is_trivially_blank(cell) {
        return;
    }
    let flags = (cell.flags & DIGEST_FLAGS).bits() as u64;
    let w1 = (col as u64) | ((cell.c as u64) << 16) | (flags << 40);
    let w2 = pack_color(cell.fg) | (pack_color(cell.bg) << 26);
    *h1 = (*h1 ^ w1).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
    *h2 = (*h2 ^ w2).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(17);
    if cell.extra.is_some() {
        if let Some(extra) = cell.zerowidth() {
            for &ch in extra {
                *h1 = (*h1 ^ (ch as u64 | (1u64 << 32))).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(19);
            }
        }
        if let Some(u) = cell.underline_color() {
            *h2 = (*h2 ^ (pack_color(u) | (1u64 << 52))).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(13);
        }
    }
}

/// Number of leading cells that matter for a row: omits trailing trivially-blank cells when
/// `can_trim` is true, while extending at least to `min_end` (for cursor or search match).
#[inline]
fn row_copy_len(
    stored: &[alacritty_terminal::term::cell::Cell],
    cols: usize,
    can_trim: bool,
    min_end: usize,
) -> usize {
    if !can_trim {
        return cols;
    }
    let mut end = stored.len().min(cols);
    while end > 0 && is_trivially_blank(&stored[end - 1]) {
        end -= 1;
    }
    end.max(min_end).min(cols)
}

/// 128-bit digest of a row's visible cells and input-row state, plus whether the row is blank.
fn row_digest_of(
    stored: &[alacritty_terminal::term::cell::Cell],
    cols: usize,
    input: Option<InputRow>,
    can_trim: bool,
) -> (RowDigest, bool) {
    let trim_len = row_copy_len(stored, cols, can_trim, 0);
    let (mut h1, mut h2) = digest_init(input, trim_len);
    let blank = alacritty_terminal::term::cell::Cell::default();
    let stored_end = trim_len.min(stored.len());
    for (col, cell) in stored[..stored_end].iter().enumerate() {
        digest_cell(&mut h1, &mut h2, col, cell, can_trim);
    }
    if stored_end < trim_len {
        for col in stored_end..trim_len {
            digest_cell(&mut h1, &mut h2, col, &blank, can_trim);
        }
    }
    ((h1, h2), trim_len == 0)
}

/// Fast `input_row` computation across contiguous rows: skips `logical_start` when the previous
/// row did not wrap, and avoids promoting raw scrollback rows.
#[derive(Default)]
struct InputRowTracker {
    prev_line: Option<Line>,
    prev_wraps: bool,
    prev_active: bool,
}

impl InputRowTracker {
    fn for_row<T>(
        &mut self,
        term: &Term<T>,
        line: Line,
        stored: &[alacritty_terminal::term::cell::Cell],
        cols: usize,
        typing: Option<Line>,
    ) -> Option<InputRow> {
        let grid = term.grid();
        let wraps_here = cols > 0 && stored.len() >= cols && stored[cols - 1].flags.contains(Flags::WRAPLINE);
        let result = if self.prev_line == Some(Line(line.0 - 1)) {
            if self.prev_wraps {
                self.prev_active.then_some(InputRow::All)
            } else {
                let active = Some(line) == typing
                    || (!grid.is_raw(line) && stored.first().is_some_and(crate::marks::is_marked));
                self.prev_active = active;
                active.then_some(InputRow::AfterPrompt)
            }
        } else {
            let input = input_row(term, line, typing);
            self.prev_active = input.is_some();
            input
        };
        self.prev_line = Some(line);
        self.prev_wraps = wraps_here;
        result
    }
}

impl Snapshot {
    /// Copy the cells of `rows` (rows of the view, top to bottom), colors resolved with
    /// `palette`, after what is copied already, updating `row_digests` inline.
    #[allow(clippy::too_many_arguments)]
    fn copy_rows<T: alacritty_terminal::event::EventListener>(
        &mut self,
        term: &Term<T>,
        content: &alacritty_terminal::term::RenderableContent,
        palette: &crate::theme::TerminalPalette,
        need_input: bool,
        has_bg_rules: bool,
        cursor: Option<CursorSnap>,
        current_match: &[(i32, Range<usize>)],
        predicted_row: Option<i32>,
        read_scratch: &mut alacritty_terminal::grid::Row<alacritty_terminal::term::cell::Cell>,
        row_digests: &mut [Option<RowDigest>],
        rows: impl IntoIterator<Item = usize>,
    ) {
        let grid = term.grid();
        let colors = content.colors;
        let offset = view_offset(term) as i32;
        let selection = content.selection;
        let typing = need_input.then(|| typing_start(term)).flatten();
        let cols = grid.columns();
        let named_bg_is_default = palette.resolve(Color::Named(NamedColor::Background), colors) == palette.background;
        let mut last_fg = (
            Color::Named(NamedColor::Foreground),
            palette.resolve(Color::Named(NamedColor::Foreground), colors),
        );
        let mut last_bg = (
            Color::Named(NamedColor::Background),
            palette.resolve(Color::Named(NamedColor::Background), colors),
        );
        let blank = alacritty_terminal::term::cell::Cell::default();
        let mut input_tracker = InputRowTracker::default();
        for row in rows {
            let line = Line(row as i32 - offset);
            let stored = grid.read_row(line, read_scratch).cells();
            let input = need_input.then(|| input_tracker.for_row(term, line, stored, cols, typing)).flatten();
            let row_selection = selection.filter(|s| line >= s.start.line && line <= s.end.line);
            let cursor_here = cursor.filter(|k| k.row == row as i32);
            let match_here = current_match.iter().find(|(r, _)| *r == row as i32).map(|(_, c)| c);
            let has_overlay = row_selection.is_some()
                || cursor_here.is_some()
                || match_here.is_some()
                || predicted_row == Some(row as i32);
            let can_trim = !has_bg_rules
                && named_bg_is_default
                && row_selection.is_none()
                && predicted_row != Some(row as i32);
            let mut min_end = 0usize;
            if let Some(k) = cursor_here {
                min_end = min_end.max(k.col + 1);
            }
            if let Some(m) = match_here {
                min_end = min_end.max(m.end);
            }
            let copy_len = row_copy_len(stored, cols, can_trim, min_end);
            let start = self.cells.len();
            self.cells.reserve(copy_len);
            let (mut h1, mut h2) = digest_init(input, copy_len);
            let compute_digest = !has_overlay;
            let stored_end = copy_len.min(stored.len());
            for (col, cell) in stored[..stored_end].iter().chain(std::iter::repeat_n(&blank, copy_len - stored_end)).enumerate() {
                if compute_digest {
                    digest_cell(&mut h1, &mut h2, col, cell, can_trim);
                }
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let mut fg = if cell.fg == last_fg.0 {
                    last_fg.1
                } else {
                    let rgb = palette.resolve(cell.fg, colors);
                    last_fg = (cell.fg, rgb);
                    rgb
                };
                let mut bg = if cell.bg == last_bg.0 {
                    last_bg.1
                } else {
                    let rgb = palette.resolve(cell.bg, colors);
                    last_bg = (cell.bg, rgb);
                    rgb
                };
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let hidden = cell.flags.contains(Flags::HIDDEN);
                let extra_start = self.extras.len() as u32;
                let underline = if cell.extra.is_some() {
                    if !hidden
                        && let Some(extra) = cell.zerowidth()
                    {
                        self.extras.extend_from_slice(extra);
                    }
                    cell.underline_color().map(|c| palette.resolve(c, colors))
                } else {
                    None
                };
                self.cells.push(SnapCell {
                    col: col as u16,
                    flags: cell.flags,
                    c: if hidden || cell.c == '\t' { ' ' } else { cell.c },
                    extra: extra_start..self.extras.len() as u32,
                    fg,
                    bg,
                    underline,
                    selected: row_selection.is_some_and(|s| s.contains(GridPoint::new(line, Column(col)))),
                });
            }
            if let Some(slot) = row_digests.get_mut(row) {
                *slot = compute_digest.then_some((h1, h2));
            }
            self.rows.push((row as i32, start..self.cells.len(), input));
        }
    }

    /// Draw typing ahead of its echo over row `row` (copied already): each predicted
    /// character that differs from the cell, dimmed, in the shell's current colors, as the
    /// shell's echo will draw it.
    fn predict(
        &mut self,
        row: i32,
        prediction: &super::predict::Overlay,
        pen: &alacritty_terminal::term::cell::Cell,
        palette: &crate::theme::TerminalPalette,
        colors: &alacritty_terminal::term::color::Colors,
    ) {
        let Some((_, range, _)) = self.rows.iter().find(|(r, _, _)| *r == row) else { return };
        let mut fg = palette.resolve(pen.fg, colors);
        let mut bg = palette.resolve(pen.bg, colors);
        if pen.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let flags = (pen.flags & (Flags::BOLD | Flags::ITALIC)) | Flags::DIM;
        for cell in &mut self.cells[range.clone()] {
            let col = cell.col as usize;
            let Some(&(_, c)) = prediction.cells.iter().find(|(c, _)| *c == col) else { continue };
            if cell.c == c {
                continue;
            }
            cell.c = c;
            cell.extra = cell.extra.start..cell.extra.start;
            cell.fg = fg;
            cell.bg = bg;
            cell.underline = None;
            cell.flags = flags;
        }
    }

    fn clear(&mut self) {
        self.cells.clear();
        self.extras.clear();
        self.rows.clear();
    }
}

/// The first row of the line at the cursor, when it is being typed at a prompt.
fn typing_start<T>(term: &Term<T>) -> Option<Line> {
    let grid = term.grid();
    let cursor = grid.cursor.point.line;
    (!term.mode().contains(TermMode::ALT_SCREEN) && cursor <= grid.bottommost_line())
        .then(|| crate::marks::logical_start(term, cursor))
        .filter(|&start| crate::marks::row_has_prompt(&grid[start]))
}

/// Whether row `line` is part of a command line (see `InputRow`): the one being typed, which
/// starts at `typing`, or one entered earlier.
fn input_row<T>(term: &Term<T>, line: Line, typing: Option<Line>) -> Option<InputRow> {
    let start = crate::marks::logical_start(term, line);
    let grid = term.grid();
    (Some(start) == typing || (!grid.is_raw(start) && crate::marks::is_marked(&grid[start][Column(0)])))
        .then_some(if start == line { InputRow::AfterPrompt } else { InputRow::All })
}

/// A link in the output: the address it opens and the cells it covers, row by row (a long
/// one wraps onto several).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TermLink {
    pub(super) url: String,
    pub(super) spans: Vec<(Line, Range<usize>)>,
    /// True when a program set the target URI via OSC 8 (whose destination can differ from the visible text).
    pub(super) osc8: bool,
}

/// Rows of a wrapped line read to find a link in it, either way from the pointer.
const LINK_ROWS: i32 = 16;

/// The link at `at`: one a program marked (OSC 8) with a web address, or an address with its
/// scheme written in the text (see `crate::links`), read across rows a long line wrapped onto.
pub(super) fn link_at<T>(term: &Term<T>, at: GridPoint) -> Option<TermLink> {
    let grid = term.grid();
    let cols = grid.columns();
    if cols == 0 || at.line < grid.topmost_line() || at.line > grid.bottommost_line() || at.column.0 >= cols {
        return None;
    }
    let row = &grid[at.line];
    if let Some(link) = row[at.column].hyperlink() {
        if !crate::links::is_openable(link.uri()) {
            return None;
        }
        let same = |col: usize| row[Column(col)].hyperlink().as_ref() == Some(&link);
        let (mut start, mut end) = (at.column.0, at.column.0 + 1);
        while start > 0 && same(start - 1) {
            start -= 1;
        }
        while end < cols && same(end) {
            end += 1;
        }
        return Some(TermLink { url: link.uri().trim().to_string(), spans: vec![(at.line, start..end)], osc8: true });
    }
    let wraps = |line: Line| grid[line][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut first = at.line;
    while first > grid.topmost_line() && at.line.0 - first.0 < LINK_ROWS && wraps(Line(first.0 - 1)) {
        first = Line(first.0 - 1);
    }
    let mut last = at.line;
    while last < grid.bottommost_line() && last.0 - at.line.0 < LINK_ROWS && wraps(last) {
        last = Line(last.0 + 1);
    }
    // Every openable scheme contains "://": skip building strings and column maps when the
    // wrapped line has no ":/" anywhere (99% of mouse moves over plain output and timestamps).
    let mut prev_colon = false;
    let mut has_scheme = false;
    'scan: for line in first.0..=last.0 {
        for cell in grid[Line(line)].iter() {
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let c = if hidden || cell.c == '\t' { ' ' } else { cell.c };
            if prev_colon && c == '/' {
                has_scheme = true;
                break 'scan;
            }
            prev_colon = c == ':' && (hidden || cell.zerowidth().is_none_or(<[char]>::is_empty));
        }
    }
    if !has_scheme {
        return None;
    }
    // The line's text; only map back to cell spans if a link actually covers the pointer.
    let mut text = String::with_capacity((last.0 - first.0 + 1) as usize * cols);
    let mut byte = None;
    for line in first.0..=last.0 {
        let line = Line(line);
        for (col, cell) in grid[line].iter().enumerate() {
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if line == at.line && col <= at.column.0 {
                byte = Some(text.len());
            }
            let hidden = cell.flags.contains(Flags::HIDDEN);
            text.push(if hidden || cell.c == '\t' { ' ' } else { cell.c });
            if !hidden
                && let Some(extra) = cell.zerowidth()
            {
                text.extend(extra.iter());
            }
        }
    }
    let range = crate::links::link_at(&text, byte?)?;
    let mut spans: Vec<(Line, Range<usize>)> = vec![];
    let mut pos = 0usize;
    'spans: for line in first.0..=last.0 {
        let line = Line(line);
        for (col, cell) in grid[line].iter().enumerate() {
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if pos >= range.end {
                break 'spans;
            }
            if pos >= range.start {
                let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
                match spans.last_mut() {
                    Some((l, cols)) if *l == line => cols.end = col + width,
                    _ => spans.push((line, col..col + width)),
                }
            }
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let c = if hidden || cell.c == '\t' { ' ' } else { cell.c };
            pos += c.len_utf8();
            if !hidden
                && let Some(extra) = cell.zerowidth()
            {
                pos += extra.iter().map(|c| c.len_utf8()).sum::<usize>();
            }
        }
    }
    Some(TermLink { url: text[range].to_string(), spans, osc8: false })
}

/// The highlight rule coloring the cell at `at`, read the way rows are drawn (`layout_row`).
pub(super) fn highlighted_at<T>(term: &Term<T>, highlighter: &highlight::Highlighter, at: GridPoint) -> Option<highlight::RuleHit> {
    let grid = term.grid();
    if term.mode().contains(TermMode::ALT_SCREEN) || at.line < grid.topmost_line() || at.line > grid.bottommost_line() {
        return None;
    }
    let row = &grid[at.line];
    let mut text = String::new();
    let mut byte = None;
    for col in 0..grid.columns() {
        let cell = &row[Column(col)];
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        if col <= at.column.0 {
            byte = Some(text.len());
        }
        let hidden = cell.flags.contains(Flags::HIDDEN);
        text.push(if hidden || cell.c == '\t' { ' ' } else { cell.c });
        if let Some(extra) = cell.zerowidth().filter(|_| !hidden) {
            text.extend(extra.iter());
        }
    }
    let byte = byte?;
    let end = match input_row(term, at.line, typing_start(term)) {
        Some(InputRow::All) => return None,
        Some(InputRow::AfterPrompt) => crate::marks::prompt_end(&text).unwrap_or(text.len()),
        None => text.len(),
    };
    (byte < end).then(|| highlighter.rule_at(&text[..end], byte)).flatten()
}

/// `text` cut to `max` characters, with an ellipsis when it was longer.
pub(super) fn ellipsize(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_string(),
    }
}

/// How far the view is scrolled up into the Scrollback.
///
/// Not always the terminal's display offset: while the view is scrolled up, a program scrolling
/// a region that doesn't start at the top raises the offset without adding to the Scrollback
/// (alacritty_terminal 0.26), and the view would start above the oldest line.
pub(super) fn view_offset<T>(term: &Term<T>) -> usize {
    term.grid().display_offset().min(term.grid().history_size())
}

/// The cursor, if it is shown in the view.
fn cursor_snap<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    content: &alacritty_terminal::term::RenderableContent,
    palette: &crate::theme::TerminalPalette,
) -> Option<CursorSnap> {
    let point = content.cursor.point;
    let row = point.line.0 + view_offset(term) as i32;
    (content.cursor.shape != CursorShape::Hidden && (0..term.screen_lines() as i32).contains(&row)).then(|| CursorSnap {
        row,
        col: point.column.0,
        shape: content.cursor.shape,
        wide: term.grid()[point].flags.contains(Flags::WIDE_CHAR),
        color: palette.resolve(Color::Named(NamedColor::Cursor), content.colors),
    })
}

/// The cursor to draw: `cursor`, or where it was drawn (`drawn`) while output that moved it
/// along its row may still bring it back (see `CURSOR_SETTLE`).
fn settle_cursor(
    cursor: Option<CursorSnap>,
    drawn: Option<CursorSnap>,
    now: Option<Instant>,
    moved: &mut Option<Instant>,
) -> Option<CursorSnap> {
    let (Some(k), Some(was), Some(now)) = (cursor, drawn, now) else {
        *moved = None;
        return cursor;
    };
    if k.row != was.row || k.col == was.col || k.shape != was.shape {
        *moved = None;
        return cursor;
    }
    let since = *moved.get_or_insert(now);
    if now.duration_since(since) >= CURSOR_SETTLE {
        *moved = None;
        return cursor;
    }
    Some(CursorSnap { col: was.col, wide: was.wide, ..k })
}

/// Whether the drawn cursor lags the terminal's (see `settle_cursor`), so another frame is due.
pub(super) fn cursor_settling(cache: &GridCache) -> bool {
    cache.cursor_moved.is_some()
}

/// The terminal font at one size: what the grid is measured and laid out with.
pub(super) struct GridFont {
    family: SharedString,
    size: Pixels,
    /// Regular, bold, italic, bold italic.
    pub(super) fonts: [gpui::Font; 4],
    pub(super) cell_w: Pixels,
    pub(super) line_h: Pixels,
    pub(super) metrics: RowTextMetrics,
}

impl GridFont {
    /// `weights`: of regular and of bold text.
    pub(super) fn new(text_system: &gpui::WindowTextSystem, family: SharedString, size: Pixels, weights: [FontWeight; 2]) -> Self {
        let mut regular = gpui::font(family);
        regular.weight = weights[0];
        regular.features = gpui::FontFeatures::disable_ligatures();
        let font_id = text_system.resolve_font(&regular);
        let cell_w = text_system.advance(font_id, size, 'm').map(|s| s.width).unwrap_or(px(8.));
        let line_h = (size * 1.32).round();
        let metrics = RowTextMetrics::new(line_h, text_system.ascent(font_id, size), text_system.descent(font_id, size));
        Self::with_metrics(regular, weights[1], size, cell_w, line_h, metrics)
    }

    pub(super) fn matches(&self, family: &SharedString, size: Pixels, weights: [FontWeight; 2]) -> bool {
        self.family == *family && self.size == size && [self.fonts[0].weight, self.fonts[1].weight] == weights
    }

    pub(super) fn with_metrics(regular: gpui::Font, bold_weight: FontWeight, size: Pixels, cell_w: Pixels, line_h: Pixels, metrics: RowTextMetrics) -> Self {
        let bold = |mut f: gpui::Font| {
            f.weight = bold_weight;
            f
        };
        let italic = |mut f: gpui::Font| {
            f.style = FontStyle::Italic;
            f
        };
        let family = regular.family.clone();
        let fonts = [regular.clone(), bold(regular.clone()), italic(regular.clone()), bold(italic(regular))];
        Self { family, size, fonts, cell_w, line_h, metrics }
    }
}

/// How the grid is drawn this frame, apart from what is in the terminal.
pub(super) struct GridLook<'a> {
    pub(super) font: &'a GridFont,
    /// The top left corner of the grid's first cell.
    pub(super) origin: gpui::Point<Pixels>,
    pub(super) scale: f32,
    pub(super) palette: &'a crate::theme::TerminalPalette,
    pub(super) highlighter: &'a Arc<highlight::Highlighter>,
    pub(super) focused: bool,
    pub(super) cursor_visible: bool,
    /// The current search match on screen, (row, columns), and its text color.
    pub(super) current_match: &'a [(i32, Range<usize>)],
    pub(super) match_foreground: Rgb,
    /// Typing drawn ahead of the server's echo (Predictive Echo): these cells dimmed, and the
    /// cursor where the typing has got to.
    pub(super) prediction: Option<&'a super::predict::Overlay>,
    /// The time now, when output that moves the cursor along its row may be drawn a moment
    /// late (see `CURSOR_SETTLE`); `None` while the user is typing, so the cursor keeps up.
    pub(super) settle_cursor: Option<Instant>,
}

/// How long the cursor stays drawn where it was when output moves it along its row. A
/// spinner's frames often come in two writes: ConPTY (a Windows shell, local or over SSH)
/// sends npm's `\r` about 15 ms before the next frame's character, so without this the cursor
/// flicks to the start of the line and back on every frame.
const CURSOR_SETTLE: Duration = Duration::from_millis(60);

thread_local! {
    /// Glyph cache shared by every `TerminalView` on the UI thread: all views draw with the
    /// same global terminal font (`Appearance`), so keeping one cache avoids duplicating up to
    /// several megabytes of shaped glyphs per open session.
    static SHARED_GLYPHS: Rc<RefCell<GlyphCache>> = Rc::new(RefCell::new(GlyphCache::default()));
    /// Highlight cache shared by every `TerminalView` on the UI thread: all views share the
    /// same global `ActiveHighlights` and dark/light background mode, avoiding duplicate per-tab
    /// caches and warming hits across split panes and tab switches.
    static SHARED_HIGHLIGHTS: Rc<RefCell<HighlightCache>> = Rc::new(RefCell::new(HighlightCache::default()));
}

/// What the grid keeps from one frame to the next: the rows laid out, and buffers reused.
///
/// A row is laid out again only when something it shows has changed: its cells (the terminal's
/// damage), the selection on it, the current search match on it or leaving it, or the cursor
/// on it or leaving it. Anything else that changes
/// how rows look (font, theme, highlight rules, size, position, scrolling) lays out every row.
///
/// The view paints its rows from here, so each view draws one grid per frame (as its `origin`
/// and `cell` already assume).
pub(super) struct GridCache {
    pub(super) glyphs: Rc<RefCell<GlyphCache>>,
    pub(super) highlights: Rc<RefCell<HighlightCache>>,
    pub(super) snapshot: Snapshot,
    scratch: RowScratch,
    /// The rows of the view, laid out.
    pub(super) rows: Vec<RowPaint>,
    /// 128-bit content digests of pure (overlay-free) cached rows, parallel to `rows`, used to
    /// reuse unchanged/shifted rows across `TermDamage::Full` scrolls and redraws.
    row_digests: Vec<Option<RowDigest>>,
    /// Reusable scratch row for `grid.read_row` (avoids promoting raw scrollback rows).
    read_scratch: alacritty_terminal::grid::Row<alacritty_terminal::term::cell::Cell>,
    /// What `rows` were laid out with, besides the cells (`None` until the first frame).
    looked: Option<LaidOutWith>,
    /// Terminal OSC 4/10/11/12 palette overrides `rows` were laid out with.
    colors: Option<alacritty_terminal::term::color::Colors>,
    /// Previous frame's `view_offset`, used as a shift hint when scrolling.
    prev_offset: usize,
    /// The selection and cursor (with focus) that `rows` show.
    selection: Option<SelectionRange>,
    cursor: Option<(Option<CursorSnap>, bool)>,
    /// Since when the cursor in the terminal has been elsewhere on its row than the one drawn.
    cursor_moved: Option<Instant>,
    /// The current search match that `rows` show.
    current_match: Vec<(i32, Range<usize>)>,
    /// The typing ahead of the echo that `rows` show.
    prediction: Option<super::predict::Overlay>,
    /// The rows to lay out this frame.
    dirty: Vec<bool>,
}

impl Default for GridCache {
    fn default() -> Self {
        Self::with_caches(
            Rc::new(RefCell::new(GlyphCache::default())),
            Rc::new(RefCell::new(HighlightCache::default())),
        )
    }
}

impl GridCache {
    fn with_caches(glyphs: Rc<RefCell<GlyphCache>>, highlights: Rc<RefCell<HighlightCache>>) -> Self {
        Self {
            glyphs,
            highlights,
            snapshot: Snapshot::default(),
            scratch: RowScratch::default(),
            rows: Vec::new(),
            row_digests: Vec::new(),
            read_scratch: alacritty_terminal::grid::Row::default(),
            looked: None,
            colors: None,
            prev_offset: 0,
            selection: None,
            cursor: None,
            cursor_moved: None,
            current_match: Vec::new(),
            prediction: None,
            dirty: Vec::new(),
        }
    }

    /// A grid cache backed by the UI thread's shared glyph and highlight caches.
    pub(super) fn with_shared_glyphs() -> Self {
        Self::with_caches(SHARED_GLYPHS.with(Rc::clone), SHARED_HIGHLIGHTS.with(Rc::clone))
    }

    /// Drop the laid-out rows, snapshot, and scratch buffers while the terminal is not displayed
    /// in any window. The shared glyph and highlight caches stay warm; the next frame lays out
    /// every visible row from the terminal grid.
    pub(super) fn release_buffers(&mut self) {
        self.snapshot = Snapshot::default();
        self.scratch = RowScratch::default();
        self.rows = Vec::new();
        self.row_digests = Vec::new();
        self.read_scratch = alacritty_terminal::grid::Row::default();
        self.looked = None;
        self.colors = None;
        self.prev_offset = 0;
        self.selection = None;
        self.cursor = None;
        self.cursor_moved = None;
        self.current_match = Vec::new();
        self.prediction = None;
        self.dirty = Vec::new();
    }
}

/// What every row's layout depends on besides its cells, the selection and the cursor.
#[derive(PartialEq)]
struct LaidOutWith {
    family: SharedString,
    font_size: Pixels,
    /// Regular and bold: changing either (Settings) shapes every row again.
    weights: [FontWeight; 2],
    cell_w: Pixels,
    line_h: Pixels,
    origin: gpui::Point<Pixels>,
    scale: f32,
    palette: crate::theme::TerminalPalette,
    match_foreground: Rgb,
    /// The rules coloring output, `None` while highlighting is off; compared by identity
    /// (and held, so the address cannot come back with other rules).
    highlighter: Option<ByAddress<highlight::Highlighter>>,
    columns: usize,
    lines: usize,
}

impl LaidOutWith {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        font: &GridFont,
        look: &GridLook,
        highlight: Option<&Arc<highlight::Highlighter>>,
        columns: usize,
        lines: usize,
    ) -> bool {
        self.family == font.family
            && self.font_size == font.size
            && self.weights == [font.fonts[0].weight, font.fonts[1].weight]
            && self.cell_w == font.cell_w
            && self.line_h == font.line_h
            && self.origin == look.origin
            && self.scale == look.scale
            && self.palette == *look.palette
            && self.match_foreground == look.match_foreground
            && match (&self.highlighter, highlight) {
                (Some(a), Some(b)) => Arc::ptr_eq(&a.0, b),
                (None, None) => true,
                _ => false,
            }
            && self.columns == columns
            && self.lines == lines
    }
}

/// An `Arc` compared by what it points to, not by value.
struct ByAddress<T>(Arc<T>);

impl<T> PartialEq for ByAddress<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Lay out the grid for one frame into `cache.rows`: copy what changed on screen and let go of
/// the terminal, then lay out those rows (the parser keeps reading output meanwhile).
///
/// This is the only reader of the terminal's damage, and resets it: the rows of a `GridCache`
/// are only right if nothing else does.
pub(super) fn layout_grid(term: &SharedTerm, shaper: &dyn Shaper, look: &GridLook, cache: &mut GridCache) {
    let GridCache {
        glyphs,
        highlights,
        snapshot,
        scratch,
        rows,
        row_digests,
        read_scratch,
        looked,
        colors: last_colors,
        prev_offset,
        selection,
        cursor: last_cursor,
        cursor_moved,
        current_match,
        prediction,
        dirty,
    } = cache;
    let font = look.font;
    snapshot.clear();
    let (cursor, highlight, columns) = {
        let mut term = term.lock();
        let lines = term.screen_lines();
        dirty.clear();
        dirty.resize(lines, false);
        // Rows the terminal changed since the last frame (it covers the cursor's moves too).
        let mut all = match term.damage() {
            TermDamage::Full => true,
            TermDamage::Partial(damaged) => {
                for line in damaged {
                    if let Some(row) = dirty.get_mut(line.line) {
                        *row = true;
                    }
                }
                false
            }
        };
        term.reset_damage();
        let content = term.renderable_content();
        let offset = view_offset(&*term);
        // The damage is for the terminal's own offset (see `view_offset`).
        all |= offset != content.display_offset || offset != *prev_offset;
        // Highlight rules color plain output; full-screen programs (vim, htop) only when asked.
        let full_screen_ok = look.highlighter.full_screen || !content.mode.contains(TermMode::ALT_SCREEN);
        let highlight = (full_screen_ok && look.highlighter.rule_count() > 0)
            .then_some(look.highlighter);
        let has_bg_rules = highlight.is_some_and(|h| h.has_background_rules());
        let columns = term.columns();
        let colors_same = last_colors
            .as_ref()
            .is_some_and(|c| (0..alacritty_terminal::term::color::COUNT).all(|i| c[i] == content.colors[i]));
        let looked_same = looked.as_ref().is_some_and(|l| l.matches(font, look, highlight, columns, lines));
        let can_reuse = looked_same && colors_same && rows.len() == lines && row_digests.len() == lines;
        if !looked_same {
            *looked = Some(LaidOutWith {
                family: font.family.clone(),
                font_size: font.size,
                weights: [font.fonts[0].weight, font.fonts[1].weight],
                cell_w: font.cell_w,
                line_h: font.line_h,
                origin: look.origin,
                scale: look.scale,
                palette: look.palette.clone(),
                match_foreground: look.match_foreground,
                highlighter: highlight.cloned().map(ByAddress),
                columns,
                lines,
            });
            all = true;
        }
        if !colors_same {
            *last_colors = Some(*content.colors);
            all = true;
        }
        // The row typing is predicted on, as a row of the view.
        let predicted_row = |p: &super::predict::Overlay| {
            let row = p.line.0 + offset as i32;
            (0..lines as i32).contains(&row).then_some(row)
        };
        let mut cursor = cursor_snap(&term, &content, look.palette).filter(|_| look.cursor_visible);
        let next_predicted = look.prediction.and_then(predicted_row);
        if let (Some(k), Some(p)) = (cursor.as_mut(), look.prediction)
            && let Some(row) = next_predicted
        {
            *k = CursorSnap { row, col: p.cursor, wide: false, ..*k };
        } else {
            cursor = settle_cursor(cursor, last_cursor.and_then(|(k, _)| k), look.settle_cursor, cursor_moved);
        }
        let cursor_state = (cursor, look.focused);

        let mut reused_full = false;
        // On `TermDamage::Full` (scrolling by output, scrolling the viewport, or TUI full
        // redraws), probe up to 2 rows against previous 128-bit row digests: if shifted/unchanged
        // rows match, rotate `rows` in place and lay out only the new/changed rows. Full floods
        // miss on the 2 probes and bail out immediately.
        if all && can_reuse && lines > 0 {
            let grid = term.grid();
            let named_bg_is_default =
                look.palette.resolve(Color::Named(NamedColor::Background), content.colors) == look.palette.background;
            let base_can_trim = !has_bg_rules && named_bg_is_default;
            let typing = highlight.is_some().then(|| typing_start(&term)).flatten();
            let has_overlay_at = |row: usize| {
                let line = Line(row as i32 - offset as i32);
                content.selection.is_some_and(|s| line >= s.start.line && line <= s.end.line)
                    || cursor.is_some_and(|k| k.row == row as i32)
                    || look.current_match.iter().any(|(r, _)| *r == row as i32)
                    || next_predicted == Some(row as i32)
            };
            let hinted_s: Option<isize> = (offset != *prev_offset).then(|| *prev_offset as isize - offset as isize);
            let mut found_shift: Option<isize> = None;
            let mut probes_tried = 0usize;
            for step in 0..lines {
                let probe = (lines / 2 + step) % lines;
                if has_overlay_at(probe) {
                    continue;
                }
                let line = Line(probe as i32 - offset as i32);
                let stored = grid.read_row(line, read_scratch).cells();
                let input = highlight.is_some().then(|| input_row(&term, line, typing)).flatten();
                let (digest, is_empty) = row_digest_of(stored, columns, input, base_can_trim);
                if is_empty {
                    continue;
                }
                if let Some(hs) = hinted_s {
                    let old_p = probe as isize + hs;
                    if (0..lines as isize).contains(&old_p) && row_digests[old_p as usize] == Some(digest) {
                        found_shift = Some(hs);
                        break;
                    }
                }
                if row_digests[probe] == Some(digest) {
                    found_shift = Some(0);
                    break;
                }
                // Check forward shifts (output scrolling up, most common) then backward shifts.
                if let Some(old_p) = (probe + 1..lines).find(|&i| row_digests[i] == Some(digest)) {
                    found_shift = Some(old_p as isize - probe as isize);
                    break;
                }
                if let Some(old_p) = (0..probe).rev().find(|&i| row_digests[i] == Some(digest)) {
                    found_shift = Some(old_p as isize - probe as isize);
                    break;
                }
                probes_tried += 1;
                if probes_tried >= 2 {
                    break;
                }
            }
            if let Some(s) = found_shift
                && s.unsigned_abs() < lines
            {
                if s > 0 {
                    let u = s as usize;
                    rows.rotate_left(u);
                    row_digests.rotate_left(u);
                } else if s < 0 {
                    let u = (-s) as usize;
                    rows.rotate_right(u);
                    row_digests.rotate_right(u);
                }
                let exposed = |r: usize| {
                    (s > 0 && r >= lines - s as usize) || (s < 0 && r < (-s) as usize)
                };
                let mut input_tracker = InputRowTracker::default();
                for r in 0..lines {
                    if exposed(r) || (s != 0 && !rows[r].prims.is_empty()) || has_overlay_at(r) {
                        dirty[r] = true;
                        row_digests[r] = None;
                        continue;
                    }
                    let line = Line(r as i32 - offset as i32);
                    let stored = grid.read_row(line, read_scratch).cells();
                    let input = highlight
                        .is_some()
                        .then(|| input_tracker.for_row(&term, line, stored, columns, typing))
                        .flatten();
                    let (digest, _) = row_digest_of(stored, columns, input, base_can_trim);
                    if row_digests[r] == Some(digest) {
                        dirty[r] = false;
                    } else {
                        dirty[r] = true;
                        row_digests[r] = None;
                    }
                }
                all = false;
                reused_full = true;
            }
        }

        if all {
            dirty.fill(true);
            row_digests.clear();
            row_digests.resize(lines, None);
        } else if !reused_full {
            // The selection isn't part of the damage: the rows it covered and covers.
            if content.selection != *selection {
                for range in [*selection, content.selection].into_iter().flatten() {
                    let first = (range.start.line.0 + offset as i32).max(0);
                    let last = (range.end.line.0 + offset as i32).min(lines as i32 - 1);
                    for row in first..=last {
                        dirty[row as usize] = true;
                    }
                }
            }
            // Nor is the current search match, whose text has its own color: its rows before and now.
            if current_match.as_slice() != look.current_match {
                for &(row, _) in current_match.iter().chain(look.current_match) {
                    if let Some(row) = usize::try_from(row).ok().and_then(|row| dirty.get_mut(row)) {
                        *row = true;
                    }
                }
            }
            // Nor is typing drawn ahead of its echo: the row it was on, and its row.
            if prediction.as_ref() != look.prediction {
                for row in [prediction.as_ref(), look.prediction].into_iter().flatten().filter_map(predicted_row) {
                    dirty[row as usize] = true;
                }
            }
            // Nor is the cursor's look (shape, color, focus): only re-layout when it changed.
            if *last_cursor != Some(cursor_state) {
                let prev_row = last_cursor.and_then(|(k, _)| k.map(|k| k.row as usize));
                let next_row = cursor.map(|k| k.row as usize);
                for row in [prev_row, next_row].into_iter().flatten() {
                    if let Some(row) = dirty.get_mut(row) {
                        *row = true;
                    }
                }
            }
        }
        *prev_offset = offset;
        *selection = content.selection;
        *last_cursor = Some(cursor_state);
        if current_match.as_slice() != look.current_match {
            *current_match = look.current_match.to_vec();
        }
        if prediction.as_ref() != look.prediction {
            *prediction = look.prediction.cloned();
        }
        rows.resize_with(lines, RowPaint::default);
        row_digests.resize(lines, None);
        if all || dirty.iter().any(|&d| d) {
            let changed = dirty.iter().enumerate().filter_map(|(row, dirty)| dirty.then_some(row));
            snapshot.copy_rows(
                &term,
                &content,
                look.palette,
                highlight.is_some(),
                has_bg_rules,
                cursor,
                look.current_match,
                next_predicted,
                read_scratch,
                row_digests,
                changed,
            );
            if let Some(p) = look.prediction
                && let Some(row) = next_predicted
                && dirty[row as usize]
            {
                snapshot.predict(row, p, &term.grid().cursor.template, look.palette, content.colors);
            }
        }
        (cursor, highlight, columns)
    };
    if snapshot.rows.is_empty() {
        return;
    }
    let ctx = RowContext {
        shaper,
        fonts: &font.fonts,
        font_size: font.size,
        origin: look.origin,
        cell_w: font.cell_w,
        line_h: font.line_h,
        scale: look.scale,
        baseline: font.metrics.baseline,
        underline_y: font.metrics.underline_y,
        strike_y: font.metrics.strike_y,
        columns,
        highlighter: highlight.map(Arc::as_ref),
        dark: look.palette.dark,
        default_bg: look.palette.background,
        selection: look.palette.selection,
        selection_foreground: look.palette.selection_foreground,
        current_match: look.current_match,
        match_foreground: look.match_foreground,
        cursor,
        focused: look.focused,
    };
    let mut glyphs = glyphs.borrow_mut();
    let mut highlights = highlights.borrow_mut();
    glyphs.prepare(&font.family, font.size, [font.fonts[0].weight, font.fonts[1].weight]);
    if let Some(highlighter) = highlight {
        highlights.prepare(highlighter, look.palette.dark);
    }
    for &(row, ref range, input) in &snapshot.rows {
        let paint = &mut rows[row as usize];
        paint.clear();
        layout_row(
            &snapshot.cells[range.clone()],
            &snapshot.extras,
            row,
            input,
            &ctx,
            &mut glyphs,
            &mut highlights,
            paint,
            scratch,
        );
    }
}

/// One glyph of a shaped cell, relative to the cell's left edge and the baseline.
#[derive(Clone, Copy)]
pub(super) struct CachedGlyph {
    pub(super) font_id: gpui::FontId,
    pub(super) id: gpui::GlyphId,
    pub(super) x: Pixels,
    pub(super) y: Pixels,
    pub(super) emoji: bool,
}

/// Shaped glyphs of one cell: almost every cell shapes to a single glyph, kept inline so
/// looking it up never chases a pointer or allocates.
pub(super) enum CachedGlyphs {
    One([CachedGlyph; 1]),
    Many(Box<[CachedGlyph]>),
}

impl CachedGlyphs {
    #[inline]
    fn from_boxed(glyphs: Box<[CachedGlyph]>) -> Self {
        if glyphs.len() == 1 { Self::One([glyphs[0]]) } else { Self::Many(glyphs) }
    }

    #[inline]
    fn as_slice(&self) -> &[CachedGlyph] {
        match self {
            Self::One(one) => one,
            Self::Many(many) => many,
        }
    }
}

/// Clusters of up to this many characters (a base character and the zero-width ones on its cell)
/// are looked up without allocating. Longer ones, such as family emoji joined with ZWJ, are rare.
pub(super) const INLINE_CLUSTER: usize = 8;

/// Entries a generation of the glyph cache grows to before it ages (see `Generations`). Two
/// generations are kept, so this many entries or more are always there: a screen in four styles
/// with thousands of different characters, CJK or combining marks fits many times over.
const GLYPH_GENERATION: usize = 16_384;

/// A cluster and its style, inline.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ClusterKey {
    style: u8,
    len: u8,
    chars: [char; INLINE_CLUSTER],
}

/// Cache entries in two generations: those used since the cache last aged, and those before.
/// Aging drops the older generation and starts a new one, so whatever was used in the last
/// frame is still there in the next, however many it was: a screen with more different
/// characters than a generation holds is never shaped again frame after frame.
pub(super) struct Generations<K, V = CachedGlyphs> {
    current: FxHashMap<K, V>,
    previous: FxHashMap<K, V>,
}

impl<K, V> Default for Generations<K, V> {
    fn default() -> Self {
        Self { current: FxHashMap::default(), previous: FxHashMap::default() }
    }
}

impl<K: Hash + Eq, V> Generations<K, V> {
    /// Start a new generation once the current one has more than `limit` entries.
    fn age(&mut self, limit: usize) {
        if self.current.len() > limit {
            // The old generation's table is cleared and reused for the new one.
            std::mem::swap(&mut self.current, &mut self.previous);
            self.current.clear();
        }
    }

    fn clear(&mut self) {
        self.current.clear();
        self.previous.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.current.len() + self.previous.len()
    }
}

/// The glyphs for each character (or base character with its combining marks) in each style,
/// shaped once and reused. Text is placed cell by cell, so shaping whole rows every frame
/// would be thrown away; during heavy output, when every row is new each frame, that
/// shaping was most of the time spent drawing.
///
/// Whatever shaping gives is kept, including a character no font has (drawn as the missing
/// glyph): it is not looked for in the fonts again.
pub(super) struct GlyphCache {
    /// The font family, size, and regular and bold weights the entries were shaped with.
    font: Option<(SharedString, Pixels, [FontWeight; 2])>,
    /// ASCII characters in each style, by style and code: most cells of most screens.
    ascii: Box<[Option<CachedGlyphs>; 4 * 128]>,
    clusters: Generations<ClusterKey>,
    /// Clusters longer than `INLINE_CLUSTER`, the style first (as a character).
    pub(super) long: Generations<Box<[char]>>,
    /// Where a long cluster's key is put together for a lookup.
    long_key: Vec<char>,
    /// Entries a generation grows to before it ages.
    pub(super) limit: usize,
}

impl Default for GlyphCache {
    fn default() -> Self {
        Self {
            font: None,
            ascii: Box::new([const { None }; 4 * 128]),
            clusters: Generations::default(),
            long: Generations::default(),
            long_key: Vec::new(),
            limit: GLYPH_GENERATION,
        }
    }
}

impl GlyphCache {
    /// Start a frame: forget everything if the font changed, and keep the cache bounded.
    pub(super) fn prepare(&mut self, family: &SharedString, size: Pixels, weights: [FontWeight; 2]) {
        if self.font.as_ref().is_none_or(|(f, s, w)| f != family || *s != size || *w != weights) {
            self.font = Some((family.clone(), size, weights));
            self.ascii.iter_mut().for_each(|slot| *slot = None);
            self.clusters.clear();
            self.long.clear();
        }
        self.clusters.age(self.limit);
        self.long.age(self.limit / 16);
    }

    /// The glyphs of a cell's text (`c` and the zero-width characters on its cell) in a style,
    /// shaped if they aren't cached yet.
    fn get(&mut self, ctx: &RowContext, style: usize, c: char, extra: &[char]) -> &[CachedGlyph] {
        self.get_with(style, c, extra, |text| shape_cluster(ctx, style, text))
    }

    pub(super) fn get_with(
        &mut self,
        style: usize,
        c: char,
        extra: &[char],
        shape: impl FnOnce(&str) -> Box<[CachedGlyph]>,
    ) -> &[CachedGlyph] {
        if extra.is_empty() && c.is_ascii() {
            return self.ascii[style * 128 + c as usize]
                .get_or_insert_with(|| CachedGlyphs::from_boxed(shape(c.encode_utf8(&mut [0; 4]))))
                .as_slice();
        }
        let text = || std::iter::once(c).chain(extra.iter().copied()).collect::<String>();
        let len = 1 + extra.len();
        if len <= INLINE_CLUSTER {
            let mut chars = ['\0'; INLINE_CLUSTER];
            chars[0] = c;
            chars[1..len].copy_from_slice(extra);
            let key = ClusterKey { style: style as u8, len: len as u8, chars };
            let Generations { current, previous } = &mut self.clusters;
            return match current.entry(key) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(
                    previous.remove(&key).unwrap_or_else(|| CachedGlyphs::from_boxed(shape(&text()))),
                ),
            }
            .as_slice();
        }
        self.long_key.clear();
        self.long_key.push(char::from(style as u8));
        self.long_key.push(c);
        self.long_key.extend_from_slice(extra);
        let Generations { current, previous } = &mut self.long;
        if !current.contains_key(self.long_key.as_slice()) {
            // Promote existing `Box<[char]>` key from `previous` without reallocating it.
            let (key, glyphs) = previous
                .remove_entry(self.long_key.as_slice())
                .unwrap_or_else(|| (self.long_key.as_slice().into(), CachedGlyphs::from_boxed(shape(&text()))));
            current.insert(key, glyphs);
        }
        current[self.long_key.as_slice()].as_slice()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.ascii.iter().flatten().count() + self.clusters.len() + self.long.len()
    }
}

/// Shapes the text of a cell: GPUI's text system, or a stand-in in tests.
pub(super) trait Shaper {
    /// The glyphs of `text`, placed relative to the first one.
    fn shape(&self, font: &gpui::Font, size: Pixels, text: &str) -> Box<[CachedGlyph]>;
}

impl Shaper for gpui::WindowTextSystem {
    fn shape(&self, font: &gpui::Font, size: Pixels, text: &str) -> Box<[CachedGlyph]> {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: Hsla::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = self.layout_line(text, size, &[run], None);
        let base = layout.runs.iter().flat_map(|r| r.glyphs.first()).next().map_or(px(0.), |g| g.position.x);
        layout
            .runs
            .iter()
            .flat_map(|r| {
                r.glyphs.iter().map(move |g| CachedGlyph {
                    font_id: r.font_id,
                    id: g.id,
                    x: g.position.x - base,
                    y: g.position.y,
                    emoji: g.is_emoji,
                })
            })
            .collect()
    }
}

/// Shape one cell's text in a style.
fn shape_cluster(ctx: &RowContext, style: usize, text: &str) -> Box<[CachedGlyph]> {
    #[cfg(all(test, target_os = "linux"))]
    SHAPED.with(|n| n.set(n.get() + 1));
    ctx.shaper.shape(&ctx.fonts[style], ctx.font_size, text)
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    /// Clusters shaped on this thread for the Linux rendering benchmark.
    static SHAPED: Cell<usize> = const { Cell::new(0) };
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn shaped_count() -> usize {
    SHAPED.with(Cell::get)
}

pub(super) fn paint_prim(window: &mut Window, prim: &Prim, color: Hsla) {
    let p = |(x, y): (f32, f32)| point(px(x), px(y));
    let path = match *prim {
        Prim::Rect { x, y, w, h, alpha } => {
            window.paint_quad(fill(Bounds::new(p((x, y)), size(px(w), px(h))), Hsla { a: color.a * alpha, ..color }));
            return;
        }
        Prim::Triangle([a, b, c]) => {
            let mut path = PathBuilder::fill();
            path.move_to(p(a));
            path.line_to(p(b));
            path.line_to(p(c));
            path.close();
            path
        }
        Prim::Chevron { points: [a, b, c], width } => {
            let mut path = PathBuilder::stroke(px(width));
            path.move_to(p(a));
            path.line_to(p(b));
            path.line_to(p(c));
            path
        }
        Prim::Arc { from, start, corner, end, to, width } => {
            // A cubic Bézier with control points 55% of the way to the corner is a close
            // match for a quarter circle.
            const K: f32 = 0.5523;
            let toward = |a: (f32, f32)| (a.0 + (corner.0 - a.0) * K, a.1 + (corner.1 - a.1) * K);
            let mut path = PathBuilder::stroke(px(width));
            path.move_to(p(from));
            path.line_to(p(start));
            path.cubic_bezier_to(p(end), p(toward(start)), p(toward(end)));
            path.line_to(p(to));
            path
        }
    };
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod cursor_settle_tests {
    use super::*;

    fn at(row: i32, col: usize) -> Option<CursorSnap> {
        Some(CursorSnap { row, col, shape: CursorShape::Beam, wide: false, color: Rgb { r: 0, g: 0, b: 0 } })
    }

    #[test]
    fn a_spinner_returning_the_cursor_to_its_row_start_and_back_does_not_move_it() {
        let t0 = Instant::now();
        let mut moved = None;
        // ConPTY's `\r`, then the next frame's character 15 ms later.
        assert!(settle_cursor(at(3, 0), at(3, 1), Some(t0), &mut moved) == at(3, 1));
        let back = t0 + Duration::from_millis(15);
        assert!(settle_cursor(at(3, 1), at(3, 1), Some(back), &mut moved) == at(3, 1));
        assert_eq!(moved, None);
    }

    #[test]
    fn a_cursor_that_stays_moved_is_drawn_there_after_the_settle_time() {
        let t0 = Instant::now();
        let mut moved = None;
        assert!(settle_cursor(at(3, 0), at(3, 5), Some(t0), &mut moved) == at(3, 5));
        assert!(settle_cursor(at(3, 0), at(3, 5), Some(t0 + CURSOR_SETTLE), &mut moved) == at(3, 0));
        assert_eq!(moved, None);
    }

    #[test]
    fn typing_and_moves_to_another_row_show_at_once() {
        let mut moved = None;
        assert!(settle_cursor(at(3, 6), at(3, 5), None, &mut moved) == at(3, 6));
        assert!(settle_cursor(at(4, 0), at(3, 5), Some(Instant::now()), &mut moved) == at(4, 0));
        assert_eq!(moved, None);
    }
}
