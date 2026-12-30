//! Copying a selection with its colors: the plain text plus an HTML version that documents,
//! mail and chat programs paste with the terminal's colors, styles and font.

use std::fmt::Write as _;

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, Rgb};
use gpui::{App, ClipboardItem};

use crate::theme::TerminalPalette;

/// How a run of characters looks. `background` is `None` on the terminal's own background.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Style {
    foreground: Rgb,
    background: Option<Rgb>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Style {
    /// Whether it looks like text without any styles.
    fn is_plain(&self, palette: &TerminalPalette) -> bool {
        self.foreground == palette.foreground
            && self.background.is_none()
            && !(self.bold || self.italic || self.underline || self.strike)
    }
}

/// The selection as an HTML fragment, or `None` without a selection. Each row loses its
/// trailing blanks, as the plain text does; with `trim`, blank rows and leading spaces at
/// the start and blank rows at the end go too.
pub(super) fn selection_html<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    palette: &TerminalPalette,
    font_family: &str,
    font_size: f32,
    trim: bool,
) -> Option<String> {
    let range = term.selection.as_ref()?.to_range(term)?;
    let grid = term.grid();
    let colors = term.colors();
    let last_column = grid.columns() - 1;
    let mut html = Fragment::new(palette, font_family, font_size, trim);
    let style_of = |(fg, bg, flags): Looks| {
        let (mut fg, mut bg) = (palette.resolve(fg, colors), palette.resolve(bg, colors));
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        Style {
            foreground: fg,
            background: (bg != palette.background).then_some(bg),
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.intersects(Flags::ALL_UNDERLINES),
            strike: flags.contains(Flags::STRIKEOUT),
        }
    };
    let blank = Cell::default();
    // A program can change the default background: then the cells a row doesn't store show.
    let blanks_show = style_of((blank.fg, blank.bg, blank.flags)).background.is_some();
    let mut run = String::new();
    let mut scratch = Default::default();
    for line in range.start.line.0..=range.end.line.0 {
        let first = line == range.start.line.0;
        let last = line == range.end.line.0;
        // A whole line kept as bytes gives its text without its cells.
        if !first && !last && !range.is_block && !blanks_show {
            let whole = term.raw_runs(Line(line), |text, fg, bg, flags| {
                let style = style_of((fg, bg, flags));
                if flags.contains(Flags::HIDDEN) {
                    run.clear();
                    run.extend(text.chars().map(|_| ' '));
                    html.push(&run, style);
                } else {
                    html.push(text, style);
                }
            });
            run.clear();
            if let Some(wraps) = whole {
                if !wraps {
                    html.end_row();
                }
                continue;
            }
        }
        let from = if first || range.is_block { range.start.column.0 } else { 0 };
        let to = if last || range.is_block { range.end.column.0 } else { last_column };
        let cells = grid.read_row(Line(line), &mut scratch);
        let stored = if blanks_show { cells.len() } else { cells.cells().len() };
        let mut looks = (blank.fg, blank.bg, blank.flags);
        for cell in cells.iter().take(stored.min(to + 1)).skip(from) {
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if (cell.fg, cell.bg, cell.flags) != looks {
                html.push(&run, style_of(looks));
                run.clear();
                looks = (cell.fg, cell.bg, cell.flags);
            }
            let hidden = cell.flags.contains(Flags::HIDDEN);
            run.push(if hidden || cell.c == '\t' { ' ' } else { cell.c });
            if !hidden {
                run.extend(cell.zerowidth().into_iter().flatten());
            }
        }
        html.push(&run, style_of(looks));
        run.clear();
        // A line that wraps onto the next continues it; otherwise a new row starts.
        let wraps = !range.is_block && to == last_column && cells[Column(last_column)].flags.contains(Flags::WRAPLINE);
        if !last && !wraps {
            html.end_row();
        }
    }
    Some(html.finish())
}

/// The colors and attributes a cell's [`Style`] comes from.
type Looks = (Color, Color, Flags);

/// The HTML, written as the text comes: a selected Scrollback is millions of characters. Blanks and
/// row ends wait until there is text after them, since those at the end may be dropped.
struct Fragment<'a> {
    html: String,
    palette: &'a TerminalPalette,
    trim: bool,
    /// The style of the text being written, in this row.
    run: Option<Style>,
    /// Blanks after the row's last text, and how many.
    blanks: Vec<(Style, usize)>,
    /// Row ends after the last text.
    breaks: usize,
    /// Text was written.
    started: bool,
}

impl<'a> Fragment<'a> {
    fn new(palette: &'a TerminalPalette, font_family: &str, font_size: f32, trim: bool) -> Self {
        let mut html = String::from("<pre style=\"font-family:'");
        push_escaped_str(&mut html, font_family);
        let _ = write!(
            html,
            "',Consolas,monospace;font-size:{}pt;color:#{:02x}{:02x}{:02x};background-color:#{:02x}{:02x}{:02x};padding:6px 8px;margin:0\">",
            (font_size * 0.75 * 10.).round() / 10.,
            palette.foreground.r, palette.foreground.g, palette.foreground.b,
            palette.background.r, palette.background.g, palette.background.b,
        );
        Self { html, palette, trim, run: None, blanks: Vec::new(), breaks: 0, started: false }
    }

    /// Add text of one style to the row.
    fn push(&mut self, text: &str, style: Style) {
        let mut shown = if style.background.is_none() { text.trim_end_matches(' ') } else { text };
        let blanks = text.len() - shown.len();
        if !shown.is_empty() {
            if self.started || !self.trim {
                self.write_waiting();
            } else {
                self.breaks = 0;
                self.blanks.clear();
                if style.background.is_none() {
                    shown = shown.trim_start_matches(' ');
                }
            }
            self.started = true;
            self.open_run(style);
            push_escaped_str(&mut self.html, shown);
        }
        if blanks > 0 {
            self.blanks.push((style, blanks));
        }
    }

    /// Write the row ends and blanks before the next text.
    fn write_waiting(&mut self) {
        self.html.extend(std::iter::repeat_n('\n', std::mem::take(&mut self.breaks)));
        for (style, count) in std::mem::take(&mut self.blanks) {
            self.open_run(style);
            self.html.extend(std::iter::repeat_n(' ', count));
        }
    }

    fn open_run(&mut self, style: Style) {
        if self.run != Some(style) {
            self.end_run();
            self.run = Some(style);
            if !style.is_plain(self.palette) {
                open_span(&mut self.html, style, self.palette);
            }
        }
    }

    fn end_run(&mut self) {
        if self.run.take().is_some_and(|style| !style.is_plain(self.palette)) {
            self.html.push_str("</span>");
        }
    }

    fn end_row(&mut self) {
        self.end_run();
        self.blanks.clear();
        self.breaks += 1;
    }

    fn finish(mut self) -> String {
        self.end_run();
        if !self.trim {
            self.html.extend(std::iter::repeat_n('\n', self.breaks));
        }
        self.html.push_str("</pre>");
        self.html
    }
}

fn open_span(html: &mut String, style: Style, palette: &TerminalPalette) {
    html.push_str("<span style=\"");
    let mut sep = false;
    let mut delim = |html: &mut String| {
        if sep {
            html.push(';');
        }
        sep = true;
    };
    if style.foreground != palette.foreground {
        delim(html);
        push_color(html, "color:#", style.foreground);
    }
    if let Some(bg) = style.background {
        delim(html);
        push_color(html, "background-color:#", bg);
    }
    if style.bold {
        delim(html);
        html.push_str("font-weight:bold");
    }
    if style.italic {
        delim(html);
        html.push_str("font-style:italic");
    }
    match (style.underline, style.strike) {
        (true, true) => {
            delim(html);
            html.push_str("text-decoration:underline line-through");
        }
        (true, false) => {
            delim(html);
            html.push_str("text-decoration:underline");
        }
        (false, true) => {
            delim(html);
            html.push_str("text-decoration:line-through");
        }
        (false, false) => {}
    }
    html.push_str("\">");
}

fn push_color(html: &mut String, property: &str, color: Rgb) {
    html.push_str(property);
    for channel in [color.r, color.g, color.b] {
        for digit in [channel >> 4, channel & 0xf] {
            html.push(b"0123456789abcdef"[digit as usize] as char);
        }
    }
}

#[inline]
fn push_escaped_char(html: &mut String, c: char) {
    match c {
        '&' => html.push_str("&amp;"),
        '<' => html.push_str("&lt;"),
        '>' => html.push_str("&gt;"),
        '"' => html.push_str("&quot;"),
        _ => html.push(c),
    }
}

fn push_escaped_str(html: &mut String, text: &str) {
    if !text.bytes().any(|b| matches!(b, b'&' | b'<' | b'>' | b'"')) {
        html.push_str(text);
        return;
    }
    for c in text.chars() {
        push_escaped_char(html, c);
    }
}

#[cfg(test)]
fn css(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// Put `text` on the clipboard, with `html` beside it where the platform can hold both.
/// Only Windows can: gpui's clipboard has no HTML entry on macOS or Linux, so `html` is
/// dropped there and callers don't build it (Settings hides "Copy colors and styles").
pub(super) fn write_clipboard(text: String, html: Option<String>, cx: &mut App) {
    #[cfg(windows)]
    if let Some(html) = &html {
        match write_with_html(&text, html) {
            Ok(()) => return,
            Err(error) => log::warn!("Copying with colors failed, copying the text alone: {error}"),
        }
    }
    let _ = html;
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

#[cfg(windows)]
fn write_with_html(text: &str, html: &str) -> anyhow::Result<()> {
    use clipboard_win::{formats::Html, options::NoClear, raw};
    let error = |e| anyhow::anyhow!("clipboard: {e}");
    let _clipboard = clipboard_win::Clipboard::new_attempts(10).map_err(error)?;
    raw::empty().map_err(error)?;
    raw::set_string_with(text, NoClear).map_err(error)?;
    let format = Html::new().ok_or_else(|| anyhow::anyhow!("clipboard: no HTML format"))?;
    raw::set_html(format.code(), html).map_err(error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(palette: &TerminalPalette) -> Style {
        Style { foreground: palette.foreground, background: None, bold: false, italic: false, underline: false, strike: false }
    }

    type Row = Vec<(char, Style)>;

    fn row(text: &str, style: Style) -> Row {
        text.chars().map(|c| (c, style)).collect()
    }

    fn fragment(rows: Vec<Row>, palette: &TerminalPalette, font_family: &str, font_size: f32, trim: bool) -> String {
        let mut html = Fragment::new(palette, font_family, font_size, trim);
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                html.end_row();
            }
            row.iter().for_each(|&(c, style)| html.push(c.encode_utf8(&mut [0; 4]), style));
        }
        html.finish()
    }

    /// The HTML made the plain way: all the selection's rows first, then trimmed, then written.
    fn html_from_rows<T>(term: &Term<T>, palette: &TerminalPalette, trim: bool) -> String {
        let range = term.selection.as_ref().unwrap().to_range(term).unwrap();
        let last_column = term.columns() - 1;
        let mut rows: Vec<Row> = vec![Vec::new()];
        for line in range.start.line.0..=range.end.line.0 {
            let (first, last) = (line == range.start.line.0, line == range.end.line.0);
            let from = if first || range.is_block { range.start.column.0 } else { 0 };
            let to = if last || range.is_block { range.end.column.0 } else { last_column };
            for column in from..=to {
                let cell = &term.grid()[Line(line)][Column(column)];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                let mut colors = [cell.fg, cell.bg].map(|color| palette.resolve(color, term.colors()));
                if cell.flags.contains(Flags::INVERSE) {
                    colors.reverse();
                }
                let style = Style {
                    foreground: colors[0],
                    background: (colors[1] != palette.background).then_some(colors[1]),
                    bold: cell.flags.contains(Flags::BOLD),
                    italic: cell.flags.contains(Flags::ITALIC),
                    underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                    strike: cell.flags.contains(Flags::STRIKEOUT),
                };
                let hidden = cell.flags.contains(Flags::HIDDEN);
                let row = rows.last_mut().unwrap();
                row.push((if hidden || cell.c == '\t' { ' ' } else { cell.c }, style));
                if !hidden {
                    row.extend(cell.zerowidth().into_iter().flatten().map(|&c| (c, style)));
                }
            }
            let wraps = term.grid()[Line(line)][Column(last_column)].flags.contains(Flags::WRAPLINE);
            if !last && (range.is_block || !wraps) {
                rows.push(Vec::new());
            }
        }
        let blank = |&(c, style): &(char, Style)| c == ' ' && style.background.is_none();
        for row in &mut rows {
            row.truncate(row.iter().rposition(|cell| !blank(cell)).map_or(0, |i| i + 1));
        }
        if trim {
            let first = rows.iter().position(|row| !row.is_empty()).unwrap_or(rows.len());
            rows.drain(..first);
            rows.truncate(rows.iter().rposition(|row| !row.is_empty()).map_or(0, |i| i + 1));
            if let Some(row) = rows.first_mut() {
                row.drain(..row.iter().take_while(|cell| blank(cell)).count());
            }
        }
        let rows = rows.iter().map(|row| {
            let runs = row.chunk_by(|a, b| a.1 == b.1).map(|run| {
                let mut html = String::new();
                let styled = !run[0].1.is_plain(palette);
                if styled {
                    open_span(&mut html, run[0].1, palette);
                }
                run.iter().for_each(|&(c, _)| push_escaped_char(&mut html, c));
                html + if styled { "</span>" } else { "" }
            });
            runs.collect::<String>()
        });
        let empty = Fragment::new(palette, "Mono", 14., trim).html;
        empty + &rows.collect::<Vec<_>>().join("\n") + "</pre>"
    }

    #[test]
    fn writing_as_the_cells_come_gives_the_same_html_as_from_whole_rows() {
        use super::super::*;
        use alacritty_terminal::vte::ansi::Processor;
        const PIECES: [&str; 20] = [
            "a", "<b>&", " ", "    ", "\t", "界", "e\u{301}", " \u{301}", "\r\n", "\r\n", "\r\n\r\n", "\x1b[31m", "\x1b[1;4m",
            "\x1b[3;9m", "\x1b[44m", "\x1b[7m", "\x1b[8m", "\x1b[0m", "\x1b[0m", "\x1b[K",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        let palette = TerminalPalette::dark();
        let mut raw = 0;
        for case in 0..400 {
            let cols = 2 + next(12);
            let (tx, _rx) = mpsc::unbounded();
            let size = GridSize { cols: cols as u16, rows: 1 + next(6) as u16, cell_width: 8, cell_height: 16 };
            let term = new_term(size, 100, EventProxy::new(tx));
            let mut term = term.lock();
            let mut output = String::new();
            if case % 4 == 0 {
                // The program sets the default background: then blank cells have a color.
                output.push_str("\x1b]11;#102030\x07");
            }
            // Some of the output long enough to be kept as bytes.
            for _ in 0..next(if case % 3 == 0 { 900 } else { 60 }) {
                output.push_str(PIECES[next(PIECES.len())]);
            }
            Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut *term, output.as_bytes());
            raw += (term.topmost_line().0..0).filter(|&line| term.grid().is_raw(Line(line))).count();
            for _ in 0..12 {
                let mut point = || GridPoint::new(term.topmost_line() + next(term.total_lines()), Column(next(cols)));
                let (start, end) = (point(), point());
                let kinds = [SelectionType::Simple, SelectionType::Block, SelectionType::Lines];
                let mut selection = Selection::new(kinds[next(3)], start, Side::Left);
                selection.update(end, Side::Right);
                if selection.to_range(&term).is_none() {
                    continue;
                }
                term.selection = Some(selection);
                for trim in [false, true] {
                    let html = selection_html(&term, &palette, "Mono", 14., trim).unwrap();
                    assert_eq!(html, html_from_rows(&term, &palette, trim), "case {case}: {:?} of {output:?}", term.selection);
                }
            }
        }
        assert!(raw > 200, "only {raw} lines kept as bytes");
    }

    #[test]
    fn runs_keep_colors_and_styles_and_escape_markup() {
        let palette = TerminalPalette::dark();
        let plain = style(&palette);
        let red = Style { foreground: palette.ansi[1], bold: true, ..plain };
        let mut first = row("ok ", plain);
        first.extend(row("<err>", red));
        let html = fragment(vec![first, row("a & b", plain)], &palette, "JetBrains Mono", 14., false);
        assert!(html.starts_with("<pre style=\"font-family:'JetBrains Mono',Consolas,monospace;font-size:10.5pt;"), "{html}");
        assert!(html.contains(&format!("ok <span style=\"color:{};font-weight:bold\">&lt;err&gt;</span>\na &amp; b</pre>", css(palette.ansi[1]))), "{html}");
    }

    #[test]
    fn a_selected_wrapped_line_keeps_its_colors_and_joins_without_a_break() {
        use super::super::*;
        use alacritty_terminal::vte::ansi::Processor;
        let (tx, _rx) = mpsc::unbounded();
        let term = new_term(GridSize { cols: 10, rows: 4, cell_width: 8, cell_height: 16 }, 100, EventProxy::new(tx));
        let mut term = term.lock();
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut *term, b"\x1b[1;31merror\x1b[0m: disk full\r\nnext");
        let mut selection = Selection::new(SelectionType::Lines, GridPoint::new(Line(0), Column(0)), Side::Left);
        selection.update(GridPoint::new(Line(1), Column(0)), Side::Right);
        term.selection = Some(selection);
        let palette = TerminalPalette::dark();
        let html = selection_html(&term, &palette, "Mono", 14., true).unwrap();
        let red = css(palette.ansi[1]);
        assert!(html.contains(&format!("<span style=\"color:{red};font-weight:bold\">error</span>: disk full</pre>")), "{html}");
    }

    #[test]
    fn trimming_drops_blank_rows_leading_spaces_and_trailing_blanks() {
        let palette = TerminalPalette::dark();
        let plain = style(&palette);
        let rows = vec![row("", plain), row("   $ ls   ", plain), row("file   ", plain), row("", plain)];
        assert!(fragment(rows.clone(), &palette, "Mono", 14., true).ends_with(">$ ls\nfile</pre>"));
        assert!(fragment(rows, &palette, "Mono", 14., false).ends_with(">\n   $ ls\nfile\n</pre>"));
    }
}
