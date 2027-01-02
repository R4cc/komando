//! Komando patch: tests that `Term::input_ascii` leaves the terminal exactly as calling
//! `Term::input` for each character does.

use crate::event::VoidListener;
use crate::grid::{BidirectionalIterator, Dimensions, Scroll};
use crate::index::{Column, Line, Point};
use crate::term::cell::{Cell, Flags, LineLength};
use crate::term::raw_lines::Style;
use crate::term::test::TermSize;
use crate::term::{Config, Term, TermDamage};
use crate::vte::ansi::cursor_icon::CursorIcon;
use crate::vte::ansi::*;

/// A terminal that receives runs of ASCII one character at a time: it forwards everything to
/// the `Term` except `input_ascii`, which is left to the trait's default (calling `input` for
/// each character).
struct Scalar<'a>(&'a mut Term<VoidListener>);

#[rustfmt::skip]
impl Handler for Scalar<'_> {
    fn set_title(&mut self, a0: Option<String>) { Handler::set_title(&mut *self.0, a0) }
    fn set_cursor_style(&mut self, a0: Option<CursorStyle>) { Handler::set_cursor_style(&mut *self.0, a0) }
    fn set_cursor_shape(&mut self, a0: CursorShape) { Handler::set_cursor_shape(&mut *self.0, a0) }
    fn input(&mut self, a0: char) { Handler::input(&mut *self.0, a0) }
    fn goto(&mut self, a0: i32, a1: usize) { Handler::goto(&mut *self.0, a0, a1) }
    fn goto_line(&mut self, a0: i32) { Handler::goto_line(&mut *self.0, a0) }
    fn goto_col(&mut self, a0: usize) { Handler::goto_col(&mut *self.0, a0) }
    fn insert_blank(&mut self, a0: usize) { Handler::insert_blank(&mut *self.0, a0) }
    fn move_up(&mut self, a0: usize) { Handler::move_up(&mut *self.0, a0) }
    fn move_down(&mut self, a0: usize) { Handler::move_down(&mut *self.0, a0) }
    fn identify_terminal(&mut self, a0: Option<char>) { Handler::identify_terminal(&mut *self.0, a0) }
    fn device_status(&mut self, a0: usize) { Handler::device_status(&mut *self.0, a0) }
    fn move_forward(&mut self, a0: usize) { Handler::move_forward(&mut *self.0, a0) }
    fn move_backward(&mut self, a0: usize) { Handler::move_backward(&mut *self.0, a0) }
    fn move_down_and_cr(&mut self, a0: usize) { Handler::move_down_and_cr(&mut *self.0, a0) }
    fn move_up_and_cr(&mut self, a0: usize) { Handler::move_up_and_cr(&mut *self.0, a0) }
    fn put_tab(&mut self, a0: u16) { Handler::put_tab(&mut *self.0, a0) }
    fn backspace(&mut self) { Handler::backspace(&mut *self.0) }
    fn carriage_return(&mut self) { Handler::carriage_return(&mut *self.0) }
    fn linefeed(&mut self) { Handler::linefeed(&mut *self.0) }
    fn bell(&mut self) { Handler::bell(&mut *self.0) }
    fn substitute(&mut self) { Handler::substitute(&mut *self.0) }
    fn newline(&mut self) { Handler::newline(&mut *self.0) }
    fn set_horizontal_tabstop(&mut self) { Handler::set_horizontal_tabstop(&mut *self.0) }
    fn scroll_up(&mut self, a0: usize) { Handler::scroll_up(&mut *self.0, a0) }
    fn scroll_down(&mut self, a0: usize) { Handler::scroll_down(&mut *self.0, a0) }
    fn insert_blank_lines(&mut self, a0: usize) { Handler::insert_blank_lines(&mut *self.0, a0) }
    fn delete_lines(&mut self, a0: usize) { Handler::delete_lines(&mut *self.0, a0) }
    fn erase_chars(&mut self, a0: usize) { Handler::erase_chars(&mut *self.0, a0) }
    fn delete_chars(&mut self, a0: usize) { Handler::delete_chars(&mut *self.0, a0) }
    fn move_backward_tabs(&mut self, a0: u16) { Handler::move_backward_tabs(&mut *self.0, a0) }
    fn move_forward_tabs(&mut self, a0: u16) { Handler::move_forward_tabs(&mut *self.0, a0) }
    fn save_cursor_position(&mut self) { Handler::save_cursor_position(&mut *self.0) }
    fn restore_cursor_position(&mut self) { Handler::restore_cursor_position(&mut *self.0) }
    fn clear_line(&mut self, a0: LineClearMode) { Handler::clear_line(&mut *self.0, a0) }
    fn clear_screen(&mut self, a0: ClearMode) { Handler::clear_screen(&mut *self.0, a0) }
    fn clear_tabs(&mut self, a0: TabulationClearMode) { Handler::clear_tabs(&mut *self.0, a0) }
    fn set_tabs(&mut self, a0: u16) { Handler::set_tabs(&mut *self.0, a0) }
    fn reset_state(&mut self) { Handler::reset_state(&mut *self.0) }
    fn reverse_index(&mut self) { Handler::reverse_index(&mut *self.0) }
    fn terminal_attribute(&mut self, a0: Attr) { Handler::terminal_attribute(&mut *self.0, a0) }
    fn set_mode(&mut self, a0: Mode) { Handler::set_mode(&mut *self.0, a0) }
    fn unset_mode(&mut self, a0: Mode) { Handler::unset_mode(&mut *self.0, a0) }
    fn report_mode(&mut self, a0: Mode) { Handler::report_mode(&mut *self.0, a0) }
    fn set_private_mode(&mut self, a0: PrivateMode) { Handler::set_private_mode(&mut *self.0, a0) }
    fn unset_private_mode(&mut self, a0: PrivateMode) { Handler::unset_private_mode(&mut *self.0, a0) }
    fn report_private_mode(&mut self, a0: PrivateMode) { Handler::report_private_mode(&mut *self.0, a0) }
    fn set_scrolling_region(&mut self, a0: usize, a1: Option<usize>) { Handler::set_scrolling_region(&mut *self.0, a0, a1) }
    fn set_keypad_application_mode(&mut self) { Handler::set_keypad_application_mode(&mut *self.0) }
    fn unset_keypad_application_mode(&mut self) { Handler::unset_keypad_application_mode(&mut *self.0) }
    fn set_active_charset(&mut self, a0: CharsetIndex) { Handler::set_active_charset(&mut *self.0, a0) }
    fn configure_charset(&mut self, a0: CharsetIndex, a1: StandardCharset) { Handler::configure_charset(&mut *self.0, a0, a1) }
    fn set_color(&mut self, a0: usize, a1: Rgb) { Handler::set_color(&mut *self.0, a0, a1) }
    fn dynamic_color_sequence(&mut self, a0: String, a1: usize, a2: &str) { Handler::dynamic_color_sequence(&mut *self.0, a0, a1, a2) }
    fn reset_color(&mut self, a0: usize) { Handler::reset_color(&mut *self.0, a0) }
    fn clipboard_store(&mut self, a0: u8, a1: &[u8]) { Handler::clipboard_store(&mut *self.0, a0, a1) }
    fn clipboard_load(&mut self, a0: u8, a1: &str) { Handler::clipboard_load(&mut *self.0, a0, a1) }
    fn decaln(&mut self) { Handler::decaln(&mut *self.0) }
    fn push_title(&mut self) { Handler::push_title(&mut *self.0) }
    fn pop_title(&mut self) { Handler::pop_title(&mut *self.0) }
    fn text_area_size_pixels(&mut self) { Handler::text_area_size_pixels(&mut *self.0) }
    fn text_area_size_chars(&mut self) { Handler::text_area_size_chars(&mut *self.0) }
    fn set_hyperlink(&mut self, a0: Option<Hyperlink>) { Handler::set_hyperlink(&mut *self.0, a0) }
    fn set_mouse_cursor_icon(&mut self, a0: CursorIcon) { Handler::set_mouse_cursor_icon(&mut *self.0, a0) }
    fn report_keyboard_mode(&mut self) { Handler::report_keyboard_mode(&mut *self.0) }
    fn push_keyboard_mode(&mut self, a0: KeyboardModes) { Handler::push_keyboard_mode(&mut *self.0, a0) }
    fn pop_keyboard_modes(&mut self, a0: u16) { Handler::pop_keyboard_modes(&mut *self.0, a0) }
    fn set_keyboard_mode(&mut self, a0: KeyboardModes, a1: KeyboardModesApplyBehavior) { Handler::set_keyboard_mode(&mut *self.0, a0, a1) }
    fn set_modify_other_keys(&mut self, a0: ModifyOtherKeys) { Handler::set_modify_other_keys(&mut *self.0, a0) }
    fn report_modify_other_keys(&mut self) { Handler::report_modify_other_keys(&mut *self.0) }
    fn set_scp(&mut self, a0: ScpCharPath, a1: ScpUpdateMode) { Handler::set_scp(&mut *self.0, a0, a1) }
}

/// xorshift64*: a small deterministic random number generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// Append a random piece of terminal output, biased towards what `input_ascii` must get right.
fn token(rng: &mut Rng, columns: usize, lines: usize, out: &mut Vec<u8>) {
    let n = |rng: &mut Rng, max: usize| rng.below(max + 1);
    let text: String = match rng.below(40) {
        // Printable ASCII, often longer than a row.
        0..=11 => {
            let len = 1 + rng.below(3 * columns + 2);
            for _ in 0..len {
                out.push(0x20 + rng.below(0x5f) as u8);
            }
            return;
        },
        12 => "\r".into(),
        13 => "\n".into(),
        14 => "\r\n".into(),
        15 => "\x08".into(),
        16 => "\t".into(),
        // Wide characters.
        17 | 18 => rng.pick(&["中", "😀", "ｗ", "中文", "a中"]).into(),
        // Zero width characters.
        19 => rng.pick(&["\u{301}", "\u{200d}", "\u{fe0f}"]).into(),
        // Other one cell wide characters.
        20 => rng.pick(&["é", "ß", "→", "ä"]).into(),
        // Charsets: DEC line drawing in G0 or G1, back to ASCII, shift out and in.
        21 => rng.pick(&["\x1b(0", "\x1b(B", "\x1b)0", "\x1b)B", "\x0e", "\x0f"]).into(),
        // Insert mode.
        22 => rng.pick(&["\x1b[4h", "\x1b[4l"]).into(),
        // Line wrapping (DECAWM).
        23 => rng.pick(&["\x1b[?7l", "\x1b[?7h"]).into(),
        // Repeat the preceding character (REP).
        24 => format!("\x1b[{}b", n(rng, 2 * columns)),
        // Scroll region.
        25 => match rng.below(3) {
            0 => "\x1b[r".into(),
            _ => format!("\x1b[{};{}r", 1 + n(rng, lines), 1 + n(rng, lines)),
        },
        // Origin mode.
        26 => rng.pick(&["\x1b[?6h", "\x1b[?6l"]).into(),
        // Cursor position, sometimes past the edges.
        27 => format!("\x1b[{};{}H", n(rng, lines + 1), n(rng, columns + 1)),
        // Erase in line or display.
        28 => format!("\x1b[{}{}", n(rng, 3), rng.pick(&["K", "J"])),
        // Attributes, including one that gives cells extra storage (underline colour).
        29 => format!(
            "\x1b[{}m",
            rng.pick(&["0", "1", "7", "31", "42", "38;5;99", "48;2;1;2;3", "58;5;3", "59", "4:3"])
        ),
        // Hyperlinks (extra storage too).
        30 => rng.pick(&["\x1b]8;id=a;http://a\x1b\\", "\x1b]8;;\x1b\\"]).into(),
        // Save and restore the cursor.
        31 => rng.pick(&["\x1b7", "\x1b8", "\x1b[s", "\x1b[u"]).into(),
        // Index, reverse index, next line.
        32 => rng.pick(&["\x1bD", "\x1bM", "\x1bE"]).into(),
        // Insert and delete lines and characters, erase characters.
        33 => format!("\x1b[{}{}", n(rng, columns), rng.pick(&["L", "M", "@", "P", "X"])),
        // Alternate screen.
        34 => rng.pick(&["\x1b[?1049h", "\x1b[?1049l"]).into(),
        // DEL, a C1 control in UTF-8, invalid UTF-8.
        35 => {
            out.extend_from_slice(match rng.below(3) {
                0 => b"\x7f",
                1 => "\u{85}".as_bytes(),
                _ => b"\xff",
            });
            return;
        },
        // Cursor movement.
        36 => format!("\x1b[{}{}", n(rng, columns), rng.pick(&["A", "B", "C", "D", "G", "d"])),
        // Screen alignment test: fill the screen with E.
        37 => "\x1b#8".into(),
        // Scroll up or down.
        38 => format!("\x1b[{}{}", n(rng, lines), rng.pick(&["S", "T"])),
        // Full reset, or a single character.
        _ => rng.pick(&["\x1bc", "a"]).into(),
    };
    out.extend_from_slice(text.as_bytes());
}

#[derive(Debug, PartialEq)]
enum Damage {
    Full,
    Lines(Vec<(usize, usize, usize)>),
}

fn take_damage(term: &mut Term<VoidListener>) -> Damage {
    let damage = match term.damage() {
        TermDamage::Full => Damage::Full,
        TermDamage::Partial(lines) => {
            Damage::Lines(lines.map(|line| (line.line, line.left, line.right)).collect())
        },
    };
    term.reset_damage();
    damage
}

fn assert_same(batched: &Term<VoidListener>, scalar: &Term<VoidListener>, context: &str) {
    for (a, b, name) in [
        (&batched.grid, &scalar.grid, "grid"),
        (&batched.inactive_grid, &scalar.inactive_grid, "inactive grid"),
    ] {
        assert_eq!(a.cursor, b.cursor, "{name} cursor: {context}");
        assert_eq!(a.saved_cursor, b.saved_cursor, "{name} saved cursor: {context}");
        assert_eq!(a.total_lines(), b.total_lines(), "{name} lines: {context}");
        assert_eq!(a.display_offset(), b.display_offset(), "{name} offset: {context}");
        for line in a.topmost_line().0..=a.bottommost_line().0 {
            let (row_a, row_b) = (&a[Line(line)], &b[Line(line)]);
            assert_eq!(row_a, row_b, "{name} line {line}: {context}");
            // Rows made from bytes may count fewer cells as occupied: `CSI K` counts them all.
            assert!(
                row_a.occ == row_b.occ
                    || row_a.iter().skip(row_a.occ).all(|cell| *cell == row_a[a.last_column()]),
                "{name} line {line} occupied: {context}"
            );
        }
        a.assert_raw_counts();
    }
    assert_eq!(batched.mode, scalar.mode, "mode: {context}");
    assert_eq!(batched.active_charset, scalar.active_charset, "charset: {context}");
    assert_eq!(batched.scroll_region, scalar.scroll_region, "scroll region: {context}");
}

/// Feed `chunks` to a terminal through `Term::input_ascii` and to another one character at a
/// time, and check they are the same after every chunk, damage included.
///
/// No terminal here is one column wide: `Term::input` panics on a wide character there, with
/// or without the patch.
fn check(columns: usize, lines: usize, history: usize, chunks: &[&[u8]], context: &str) {
    let size = TermSize::new(columns, lines);
    let config = || Config { scrolling_history: history, ..Config::default() };
    // Once with lines kept as bytes wherever they can be (see `raw_lines`), and once without.
    for min_bytes in [1, usize::MAX] {
        let mut batched = Term::new(config(), &size, VoidListener);
        batched.raw.min_bytes = min_bytes;
        let mut scalar = Term::new(config(), &size, VoidListener);
        let mut batched_parser: Processor = Processor::new();
        let mut scalar_parser: Processor = Processor::new();

        for (i, chunk) in chunks.iter().enumerate() {
            batched_parser.advance(&mut batched, chunk);
            scalar_parser.advance(&mut Scalar(&mut scalar), chunk);
            let context = format!("{context}, after chunk {i} {:?}", String::from_utf8_lossy(chunk));
            assert_same(&batched, &scalar, &context);
            assert_eq!(take_damage(&mut batched), take_damage(&mut scalar), "damage: {context}");
        }
    }
}

/// Komando patch: SGR parameters, among them ones vte skips, and 32 and 33 of them: it takes at
/// most 32.
const SGR: &[&str] = &[
    "", "0", "1", "2", "3", "4", "7", "9", "22", "31", "39", "42", "49", "97", "104", "1;32",
    "0;1;4;35", "38;5;99", "38;2;10;20;30", "48;5;7;49", "38;5", "38;5;256;1", "38;9;3",
    "38;2;1;2", ";", "31;", "5", "123", "99999999", "58;5;3", "158", "1:2", "4:3",
    "1;2;3;4;5;6;7;8;9;1;2;3;4;5;6;7;8;9;1;2;3;4;5;6;7;8;9;1;2;3;4;31",
    "1;2;3;4;5;6;7;8;9;1;2;3;4;5;6;7;8;9;1;2;3;4;5;6;7;8;9;1;2;3;4;5;31",
];

/// Komando patch: a line of output, mostly one that `raw_lines` keeps as bytes.
fn line(rng: &mut Rng, columns: usize, lines: usize, out: &mut Vec<u8>) {
    for _ in 0..rng.below(8) {
        let text = match rng.below(30) {
            0..=7 => {
                let len = rng.below(columns / 2 + 2);
                out.extend((0..len).map(|_| 0x20 + rng.below(0x5f) as u8));
                continue;
            },
            8..=15 => format!("\x1b[{}m", rng.pick(SGR)),
            16..=18 => rng.pick(&["é", "→", "Привет", "ß", "✓", "\u{ad}"]).into(),
            19 | 20 => rng.pick(&["中", "一二", "😀", "，", "\u{4dc0}"]).into(),
            21 | 22 => "\t".into(),
            23 | 24 => rng.pick(&["\x1b[K", "\x1b[0K", "\x1b[2K", "\x1b[1K"]).into(),
            25 => "\r".into(),
            26 => rng
                .pick(&["\x1b[?7l", "\x1b[?7h", "\x1b[3g", "\x1bH", "\u{301}", "\x1b[5b"])
                .into(),
            // About a whole row, or several.
            27 => {
                let len = (columns - rng.below(3).min(columns)) * (1 + rng.below(3));
                out.extend((0..len).map(|_| b'a' + rng.below(26) as u8));
                continue;
            },
            28 if rng.below(4) == 0 => {
                token(rng, columns, lines, out);
                continue;
            },
            _ => continue,
        };
        out.extend_from_slice(text.as_bytes());
    }
    if rng.below(3) != 0 {
        out.extend_from_slice(b"\x1b[0m");
    }
    out.extend_from_slice(if rng.below(20) == 0 { b"\n" } else { b"\r\n" });
}

/// Komando patch: lines kept as bytes read exactly as if every character had been written to
/// its cell, through resizes, scrolling, trimming and hiding the history, whether their cells
/// are kept (`Index`) or made for one look (`Grid::read_row`).
#[test]
fn raw_lines_read_like_cells() {
    let mut rng = Rng(0x1357_9bdf_0246_8ace);
    let mut kept = 0;
    for case in 0..1500 {
        let mut columns = [2, 5, 9, 16, 17, 40, 80][rng.below(7)];
        let mut lines = [1, 2, 3, 8][rng.below(4)];
        let history = [0, 3, 50, 5000][rng.below(4)];
        let config = Config { scrolling_history: history, ..Config::default() };
        let size = TermSize::new(columns, lines);
        let mut raw = Term::new(config.clone(), &size, VoidListener);
        raw.raw.min_bytes = 1;
        let mut cells = Term::new(config, &size, VoidListener);
        let mut parsers: [Processor; 2] = [Processor::new(), Processor::new()];
        for step in 0..12 {
            let mut bytes = Vec::new();
            for _ in 0..rng.below(120) {
                line(&mut rng, columns, lines, &mut bytes);
            }
            let mut rest = &bytes[..];
            while !rest.is_empty() {
                let (chunk, tail) = rest.split_at(1 + rng.below(rest.len()));
                parsers[0].advance(&mut raw, chunk);
                parsers[1].advance(&mut Scalar(&mut cells), chunk);
                rest = tail;
            }

            let context = format!("case {case}, step {step} ({columns}x{lines})");
            let grid = &raw.grid;
            kept += (1..=grid.history_size() as i32).filter(|&l| grid.is_raw(Line(-l))).count();
            assert_eq!(grid.total_lines(), cells.grid.total_lines(), "{context}");
            assert_eq!(grid.display_offset(), cells.grid.display_offset(), "{context}");
            assert_eq!(raw.vi_mode_cursor.point, cells.vi_mode_cursor.point, "{context}");
            let mut scratch = Default::default();
            let mut raw_text = String::new();
            for line in (grid.topmost_line().0..=grid.bottommost_line().0).map(Line) {
                let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
                let first = &cells.grid[line][Column(0)];
                let expected = (!first.flags.intersects(spacer)).then_some(first.c);
                assert_eq!(raw.first_char(line), expected, "{line:?}: {context}");
                raw_text.clear();
                if let Some(wraps) = raw.append_raw_text(line, &mut raw_text) {
                    let expected_row = &cells.grid[line];
                    let expected_len = expected_row.line_length().0;
                    let expected_cells = &expected_row.cells()[..expected_len];
                    assert!(
                        !expected_cells.iter().any(|c| c.c == '\t'),
                        "raw text skipped a tab: {line:?}: {context}",
                    );
                    let expected_text: String = expected_cells
                        .iter()
                        .filter(|c| !c.flags.intersects(spacer))
                        .map(|c| c.c)
                        .collect();
                    let expected_wraps =
                        expected_len > 0 && expected_cells[expected_len - 1].flags.contains(Flags::WRAPLINE);
                    assert_eq!(wraps, expected_wraps, "raw text wraps: {line:?}: {context}");
                    if wraps {
                        assert_eq!(raw_text, expected_text, "raw text wrapped: {line:?}: {context}");
                    } else {
                        assert_eq!(
                            raw_text.trim_end_matches(' '),
                            expected_text.trim_end_matches(' '),
                            "raw text: {line:?}: {context}",
                        );
                    }
                }
                let row = grid.read_row(line, &mut scratch);
                assert_eq!(row, &cells.grid[line], "{line:?}: {context}");
                let mut runs = Vec::new();
                let whole = raw.raw_runs(line, |text, fg, bg, flags| {
                    runs.extend(text.chars().map(|c| (c, fg, bg, flags)));
                });
                raw_text.clear();
                assert_eq!(whole, raw.append_raw_text(line, &mut raw_text), "{line:?}: {context}");
                if whole.is_some() {
                    let kind = Flags::WIDE_CHAR | Flags::WRAPLINE;
                    let shown = row.iter().filter(|cell| !cell.flags.intersects(spacer));
                    let mut shown = shown.map(|cell| (cell.c, cell.fg, cell.bg, cell.flags - kind));
                    assert!(runs.into_iter().eq(shown.by_ref().take(raw_text.chars().count())), "{line:?}: {context}");
                    assert!(shown.all(|cell| cell.0 == ' ' && cell.2 == Style::DEFAULT.bg), "{line:?}: {context}");
                }
            }
            let point = |rng: &mut Rng| {
                Point::new(grid.topmost_line() + rng.below(grid.total_lines()), Column(rng.below(columns)))
            };
            let (a, b) = (point(&mut rng), point(&mut rng));
            let copied = |term: &Term<VoidListener>| term.bounds_to_string(a.min(b), a.max(b));
            assert_eq!(copied(&raw), copied(&cells), "{a:?} to {b:?}: {context}");
            if rng.below(2) == 0 {
                assert_same(&raw, &cells, &context);
            }

            match rng.below(9) {
                0..=2 => {
                    columns = 2 + rng.below(2 * columns);
                    lines = 1 + rng.below(8);
                    raw.resize(TermSize::new(columns, lines));
                    cells.resize(TermSize::new(columns, lines));
                    let context = format!("{context}, resized to {columns}x{lines}");
                    assert_same(&raw, &cells, &context);
                },
                3 => {
                    let scroll = Scroll::Delta(rng.below(20) as i32 - 8);
                    raw.scroll_display(scroll);
                    cells.scroll_display(scroll);
                },
                4 => _ = raw.grid.trim_history(rng.below(200)),
                5 => {
                    raw.grid.hide_history();
                    cells.grid.hide_history();
                },
                6 => {
                    raw.grid.restore_history();
                    cells.grid.restore_history();
                    assert_same(&raw, &cells, &format!("{context}, restored"));
                },
                7 => {
                    let history = rng.below(60);
                    raw.grid.update_history(history);
                    cells.grid.update_history(history);
                },
                _ => {
                    for i in (0..raw.grid.total_lines()).filter(|i| i % 3 == case % 3) {
                        let line = raw.grid.topmost_line() + i;
                        raw.grid.compact_row(line, i % 2 == 0);
                    }
                },
            }
            raw.grid.assert_raw_counts();
        }
    }
    assert!(kept > 50_000, "only {kept} lines kept as bytes");
}

/// Komando patch: when `process_ground` hands a line off to `vte`'s fallback loop (e.g., a
/// wrapped line while filling the screen or a chunk starting with `input_needs_wrap`), `vte`
/// returns after `\n` so `process_ground` and raw-line storage re-engage on the next line
/// within the same chunk instead of staying in the cell-by-cell fallback for the entire chunk.
#[test]
fn wrapped_line_reenters_raw_lines_in_same_chunk() {
    let size = TermSize::new(40, 4);
    let config = Config { scrolling_history: 500, ..Config::default() };
    let mut term = Term::new(config, &size, VoidListener);
    let mut parser: Processor = Processor::new();

    // Case 1: starts on row 0, wraps before reaching the bottom row, then emits 100 log lines.
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"short\r\n");
    chunk.extend_from_slice(&[b'x'; 70]);
    chunk.extend_from_slice(b"\r\n");
    for i in 0..100 {
        chunk.extend_from_slice(format!("\x1b[32mINFO\x1b[0m line {i:03} ok\r\n").as_bytes());
    }
    parser.advance(&mut term, &chunk);

    // Case 2: chunk 1 ends with `input_needs_wrap = true`; chunk 2 finishes the wrapped line
    // and emits 100 more log lines.
    parser.advance(&mut term, &[b'y'; 40]);
    assert!(term.grid.cursor.input_needs_wrap);
    let mut chunk2 = Vec::new();
    chunk2.extend_from_slice(b"wrapped tail\r\n");
    for i in 0..100 {
        chunk2.extend_from_slice(format!("\x1b[33mWARN\x1b[0m line {i:03} ok\r\n").as_bytes());
    }
    parser.advance(&mut term, &chunk2);

    let grid = term.grid();
    let hist = grid.history_size() as i32;
    let raw = (1..=hist).filter(|&l| grid.is_raw(Line(-l))).count();
    assert!(raw > 140, "expected most lines in both chunks to stay raw, got {raw}/{hist}");
}

#[test]
fn printable_ascii_is_one_cell_wide() {
    use unicode_width::UnicodeWidthChar;
    for byte in 0x20..=0x7eu8 {
        assert_eq!((byte as char).width(), Some(1), "{byte:#x}");
    }
}

#[test]
fn input_ascii_matches_input_on_tricky_cases() {
    let cases: &[(&str, &[&str])] = &[
        ("run wraps at the last column", &["abcdefghijklmnopqrstuvwxyz"]),
        ("run ends exactly at the last column", &["0123456789", "x"]),
        ("wrap pending at run start", &["012345678", "9", "abc"]),
        ("DECAWM off", &["\x1b[?7l", "0123456789abcdef", "gh", "\x1b[?7h", "ij"]),
        ("DECAWM off, wide char at the end", &["\x1b[?7l", "012345678中", "abc"]),
        ("insert mode", &["0123456789", "\r\x1b[4h", "abc", "\x1b[4l", "de"]),
        ("DEC line drawing", &["\x1b(0", "lqqk", "\x1b(B", "lqqk", "\x1b)0\x0e", "xx\x0f", "x"]),
        ("REP after a run", &["abc\x1b[5b", "\x1b[20b", "x\x1b[b"]),
        ("REP after a wide char", &["中\x1b[3b", "ab\x1b[2b"]),
        ("overwrite a wide char", &["中中中中中", "\r", "a", "\x1b[3G", "bc"]),
        ("overwrite a wide char spacer", &["中中中中中", "\x1b[2G", "a", "\x1b[5G", "bcd"]),
        ("wide char wrapped with a leading spacer", &["012345678中", "\r", "ab", "\x1bM\r", "x"]),
        ("leading spacer above", &["012345678中", "\x1b[1G", "q", "\x1b[2G", "r"]),
        ("split mid escape", &["ab\x1b", "[3", "1mcd", "\x1b[", "0m", "e\x1b]8;id=x;x", "\x1b\\g"]),
        ("scroll region", &["\x1b[2;3r", "\x1b[3;1H", "0123456789012345678901234567890123"]),
        ("origin mode", &["\x1b[2;4r\x1b[?6h", "\x1b[3;5H", "0123456789abcdefghijklmnopqrst"]),
        ("underline colour, hyperlink", &["\x1b[58;5;3mab", "\x1b]8;id=u;u\x1b\\cd", "efghijklm"]),
        ("zero width after a run", &["abc\u{301}", "0123456789\u{301}"]),
        ("alternate screen", &["ab\x1b[?1049h", "0123456789abc", "\x1b[?1049l", "de"]),
    ];
    let split_utf8: &[&[u8]] = &[b"ab\xe4", b"\xb8", b"\xadcd", b"\xf0\x9f", b"\x98\x80ef"];
    let cases = cases
        .iter()
        .map(|(name, chunks)| (*name, chunks.iter().map(|chunk| chunk.as_bytes()).collect()))
        .chain([("split mid UTF-8", split_utf8.to_vec())]);
    for (name, chunks) in cases {
        for (columns, lines, history) in [(10, 4, 0), (10, 4, 3), (2, 1, 0), (3, 3, 2)] {
            check(columns, lines, history, &chunks, &format!("{name} ({columns}x{lines})"));
        }
    }
}

#[test]
fn input_ascii_matches_input_on_random_output() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for case in 0..4000 {
        let columns = [2, 3, 5, 8, 13, 21, 80][rng.below(7)];
        let lines = [1, 2, 3, 5, 8][rng.below(5)];
        let history = [0, 3, 50][rng.below(3)];
        let mut bytes = Vec::new();
        for _ in 0..1 + rng.below(80) {
            token(&mut rng, columns, lines, &mut bytes);
        }

        // Split it anywhere, including inside escapes and UTF-8 sequences.
        let mut chunks = Vec::new();
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let len = match rng.below(4) {
                0 => rest.len(),
                1 => 1,
                _ => 1 + rng.below(rest.len().min(40)),
            };
            let (chunk, tail) = rest.split_at(len.min(rest.len()));
            chunks.push(chunk);
            rest = tail;
        }

        check(columns, lines, history, &chunks, &format!("case {case} ({columns}x{lines})"));
    }
}

#[test]
fn input_ascii_writes_cells() {
    // The cells themselves, independent of the scalar path.
    let mut term = Term::new(Config::default(), &TermSize::new(5, 2), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, b"\x1b[31mabcdefg");
    let row0: String = (0..5).map(|column| term.grid[Line(0)][Column(column)].c).collect();
    let row1: String = (0..2).map(|column| term.grid[Line(1)][Column(column)].c).collect();
    assert_eq!(row0, "abcde");
    assert_eq!(row1, "fg");
    assert!(term.grid[Line(0)][Column(4)].flags.contains(Flags::WRAPLINE));
    assert_eq!(term.grid[Line(1)][Column(0)].fg, Color::Named(NamedColor::Red));
    assert_eq!(term.grid.cursor.point.column, Column(2));
    assert_eq!(term.grid[Line(1)][Column(2)], Cell::default());
}

/// Komando patch: a line whose last cell is the spacer of a wide character that wrapped onto
/// the next line copies with that character, taken from the next line, also on the topmost
/// line (upstream took the line above's first character, and panicked on the topmost line).
#[test]
fn a_wrapped_wide_character_is_copied_from_the_next_line() {
    for (before, line) in [("", 0), ("A\r\n", 1)] {
        let mut term = Term::new(Config::default(), &TermSize::new(10, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, format!("{before}xxxxxxxxx\u{1F600}").as_bytes());
        let (start, end) = (Point::new(Line(line), Column(0)), Point::new(Line(line), Column(9)));
        assert_eq!(term.bounds_to_string(start, end), "xxxxxxxxx\u{1F600}", "{before:?}");
    }
}

/// Komando patch: growing scrollback across multiple `MAX_CACHE_SIZE` chunks without rezeroing
/// preserves every history line's order and content.
#[test]
fn scrollback_growth_preserves_every_line() {
    let config = Config { scrolling_history: 3_500, ..Config::default() };
    let mut term = Term::new(config, &TermSize::new(20, 4), VoidListener);
    let mut parser: Processor = Processor::new();
    let total = 3_200usize;
    for i in 0..total {
        let line = format!("line-{i:04}\r\n");
        parser.advance(&mut term, line.as_bytes());
    }
    assert_eq!(term.grid.history_size(), total - 3);
    for i in 0..total {
        let grid_line = Line(i as i32 - (total as i32 - 3));
        let text: String = (0..9).map(|c| term.grid[grid_line][Column(c)].c).collect();
        assert_eq!(text, format!("line-{i:04}"), "line {i} at {grid_line:?}");
    }
}

/// Komando patch: every codepoint handled by `Term::process_ground`'s fast UTF-8 paths has
/// the exact display width assumed there (`unicode-width` must agree for every scalar).
#[test]
fn fast_utf8_ranges_match_unicode_width() {
    use unicode_width::UnicodeWidthChar;

    for cp in 0x00A0u32..=0x02FF {
        if cp == 0x00AD {
            continue;
        }
        let ch = char::from_u32(cp).unwrap();
        assert_eq!(ch.width(), Some(1), "U+{cp:04X} ({ch:?}) width mismatch");
    }
    for cp in (0x0400u32..=0x0482).chain(0x048Au32..=0x04FF) {
        let ch = char::from_u32(cp).unwrap();
        assert_eq!(ch.width(), Some(1), "U+{cp:04X} ({ch:?}) width mismatch");
    }
    for cp in 0x4E00u32..=0x9FFF {
        let ch = char::from_u32(cp).unwrap();
        assert_eq!(ch.width(), Some(2), "U+{cp:04X} ({ch:?}) width mismatch");
    }
}

/// Komando patch: a terminal that trims its history rows (see `Row::trim`) reads exactly like
/// one that doesn't, through random output that fills and recycles the history, and resizes
/// that rewrap it, narrower and wider.
#[test]
fn trimmed_history_reads_like_a_full_one() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for case in 0..9 {
        let mut columns = [13, 40, 80][case % 3];
        let mut lines = [1, 3, 8][case / 3 % 3];
        let size = TermSize::new(columns, lines);
        let config = || Config { scrolling_history: 4_096, ..Config::default() };
        let mut trimmed = Term::new(config(), &size, VoidListener);
        let mut full = Term::new(config(), &size, VoidListener);
        // Lines kept as bytes have nothing to trim.
        trimmed.raw.min_bytes = usize::MAX;
        full.raw.min_bytes = usize::MAX;
        let mut parsers: [Processor; 2] = [Processor::new(), Processor::new()];
        let mut was_trimmed = 0;
        for round in 0..4 {
            let mut bytes = Vec::new();
            // Mostly lines of text, some colored, some wrapping, with random escapes between.
            for i in 0..5_000 {
                // Back to the primary screen and a full scroll region now and then: only that
                // scrolls into the history.
                if i % 100 == 0 {
                    bytes.extend_from_slice(b"\x1b[?1049l\x1b[r\x1b[0m");
                }
                match rng.below(8) {
                    0 => token(&mut rng, columns, lines, &mut bytes),
                    1 => bytes.extend_from_slice(b"\x1b[44mblue\x1b[K\x1b[0m\r\n"),
                    2 => bytes.extend_from_slice(format!("{}\r\n", "w".repeat(rng.below(3 * columns))).as_bytes()),
                    _ => bytes.extend_from_slice(format!("line {i} {}\r\n", "x".repeat(rng.below(columns))).as_bytes()),
                }
            }
            // `ESC c` clears the history: leave it out, so it fills.
            let bytes: Vec<u8> = String::from_utf8_lossy(&bytes).replace("\x1bc", "").into_bytes();
            // Trimmed between pieces of output, some of the rows only, as output pauses would.
            for chunk in bytes.chunks(1 + rng.below(4_000)) {
                parsers[0].advance(&mut trimmed, chunk);
                parsers[1].advance(&mut full, chunk);
                trimmed.grid.trim_history(rng.below(3_000));
            }
            let context = format!("case {case} ({columns}x{lines}), round {round}");
            assert_reads_the_same(&trimmed, &full, &context);
            let grid = &trimmed.grid;
            was_trimmed += (1..=grid.history_size() as i32).filter(|&l| grid[Line(-l)].is_trimmed()).count();

            columns = [columns + 1, columns / 2 + 2, columns * 2, columns - 1][round];
            lines = [lines, lines + 2, lines.max(2) - 1, lines][round];
            trimmed.resize(TermSize::new(columns, lines));
            full.resize(TermSize::new(columns, lines));
            assert_reads_the_same(&trimmed, &full, &format!("{context}, resized to {columns}x{lines}"));
        }
        // 13 columns leave too few blank cells to trim (`TRIM_MIN_CELLS`).
        assert!(case % 3 == 0 || was_trimmed > 0, "case {case}: no row was trimmed");
    }
}

fn assert_reads_the_same(a: &Term<VoidListener>, b: &Term<VoidListener>, context: &str) {
    let (a, b) = (&a.grid, &b.grid);
    assert_eq!(a.cursor, b.cursor, "cursor: {context}");
    assert_eq!(a.total_lines(), b.total_lines(), "lines: {context}");
    for line in a.topmost_line().0..=a.bottommost_line().0 {
        let (row_a, row_b) = (&a[Line(line)], &b[Line(line)]);
        assert_eq!(row_a.len(), row_b.len(), "line {line} length: {context}");
        assert!(row_a.iter().eq(row_b.iter()), "line {line}: {context}");
        assert!(
            (0..a.columns()).all(|column| row_a[Column(column)] == row_b[Column(column)]),
            "line {line} by column: {context}"
        );
        assert_eq!(row_a, row_b, "line {line}: {context}");
    }
}

#[test]
fn a_cell_keeps_a_bounded_number_of_combining_characters() {
    let mut term = Term::new(Config::default(), &TermSize::new(4, 2), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, format!("e{}x", "\u{301}".repeat(10_000)).as_bytes());
    let row = &term.grid[Line(0)];
    assert_eq!(row[Column(0)].zerowidth().map(<[char]>::len), Some(32));
    assert_eq!((row[Column(0)].c, row[Column(1)].c), ('e', 'x'));
}

/// Rows written as cells that `trim_history` keeps as bytes read the same after it, and nearly
/// all rows of ordinary output can be kept so. Rows that hold more than a raw line does stay.
#[test]
fn trimmed_rows_kept_as_bytes_read_the_same() {
    let mut rng = Rng(0x0bad_cafe_1234_5678);
    let (mut packed, mut rows) = (0, 0);
    for case in 0..1500 {
        let (columns, lines) = ([2, 5, 9, 16, 40, 80][rng.below(6)], [1, 3, 8][rng.below(3)]);
        let mut term = Term::new(Config::default(), &TermSize::new(columns, lines), VoidListener);
        term.raw.min_bytes = usize::MAX;
        let mut parser: Processor = Processor::new();
        let mut bytes = Vec::new();
        for _ in 0..rng.below(80) {
            line(&mut rng, columns, lines, &mut bytes);
        }
        parser.advance(&mut term, &bytes);
        if term.mode.contains(crate::term::TermMode::ALT_SCREEN) {
            continue;
        }
        let before = term.grid.clone();
        while term.grid.trim_history(1 + rng.below(50)) > 0 {}
        term.grid.assert_raw_counts();
        for l in (term.grid.topmost_line().0..0).map(Line) {
            rows += 1;
            packed += term.grid.is_raw(l) as usize;
            assert_eq!(term.grid[l], before[l], "{l:?}, case {case}");
        }
    }
    assert!(packed * 10 > rows * 8, "only {packed} of {rows} rows kept as bytes");
}

/// Wrapped lines kept as bytes wrap at another width into the rows their cells do, and stay bytes.
#[test]
fn wrapped_raw_lines_rewrap_like_cells() {
    let mut rng = Rng(0x7777_1234_5678_9abc);
    let (mut kept, mut wrapped) = (0, 0);
    for case in 0..4000 {
        let columns = 2 + rng.below(12);
        let size = TermSize::new(columns, 3);
        let mut raw = Term::new(Config::default(), &size, VoidListener);
        raw.raw.min_bytes = 1;
        let mut cells = Term::new(Config::default(), &size, VoidListener);
        let mut bytes = Vec::new();
        for _ in 0..1 + rng.below(3) {
            for _ in 0..rng.below(6) {
                match rng.below(8) {
                    0 | 1 => bytes.resize(bytes.len() + rng.below(columns), b' '),
                    2 => bytes.extend(format!("\x1b[{}m", rng.pick(&["", "31", "7", "2", "4;48;5;3", "49"])).bytes()),
                    3 => bytes.extend(rng.pick(&["é", "→", "中", "\t"]).bytes()),
                    _ => bytes.extend((0..rng.below(2 * columns)).map(|i| b'a' + i as u8 % 26)),
                }
            }
            bytes.extend_from_slice(b"\x1b[m\r\n");
        }
        bytes.extend_from_slice(b"\r\n\r\n\r\n");
        let mut parsers: [Processor; 2] = [Processor::new(), Processor::new()];
        parsers[0].advance(&mut raw, b"\r\n\r\n\r\n");
        parsers[0].advance(&mut raw, &bytes);
        parsers[1].advance(&mut Scalar(&mut cells), b"\r\n\r\n\r\n");
        parsers[1].advance(&mut Scalar(&mut cells), &bytes);
        let mut context = format!("case {case}: {:?} at {columns}", String::from_utf8_lossy(&bytes));
        for _ in 0..3 {
            let scroll = Scroll::Delta(rng.below(12) as i32 - 4);
            raw.scroll_display(scroll);
            cells.scroll_display(scroll);
            let columns = 2 + rng.below(20);
            context += &format!(", then {columns} (view {})", raw.grid.display_offset());
            raw.resize(TermSize::new(columns, 3));
            cells.resize(TermSize::new(columns, 3));
            assert_same(&raw, &cells, &context);
            for l in (raw.grid.topmost_line().0..0).map(Line) {
                if raw.grid[l][raw.grid.last_column()].flags.contains(Flags::WRAPLINE) {
                    wrapped += 1;
                    kept += raw.grid.is_raw(l) as usize;
                }
            }
        }
    }
    assert!(kept * 2 > wrapped, "only {kept} of {wrapped} wrapped rows are still bytes");
}

/// A cursor saved while it waited to wrap comes back in the middle of a line once the terminal is
/// wider. With line wrapping off, all the text after it is written, not only its last character.
#[test]
fn text_after_a_cursor_restored_in_a_wider_terminal_is_kept() {
    let mut terms = [(), ()].map(|()| Term::new(Config::default(), &TermSize::new(5, 2), VoidListener));
    let [batched, scalar] = &mut terms;
    let mut parsers: [Processor; 2] = [Processor::new(), Processor::new()];
    for (bytes, columns) in [(&b"abcde\x1b7"[..], 12), (b"\x1b[?7l\x1b8fghij", 12), (b"klmnopqr", 12)] {
        parsers[0].advance(batched, bytes);
        parsers[1].advance(&mut Scalar(scalar), bytes);
        assert_same(batched, scalar, &format!("{:?}", String::from_utf8_lossy(bytes)));
        batched.resize(TermSize::new(columns, 2));
        scalar.resize(TermSize::new(columns, 2));
    }
    assert_eq!(batched.grid[Line(0)].iter().map(|c| c.c).collect::<String>(), "abcdfghijklr");
}

/// The alternate screen isn't rewrapped, so a line that wrapped ends short of a wider one's edge
/// until the program draws it again. Whether it goes on in the next row is up to its cells then.
#[test]
fn a_raw_line_that_wrapped_in_a_narrower_alternate_screen_reads_as_cells() {
    let mut term = Term::new(Config::default(), &TermSize::new(5, 3), VoidListener);
    term.raw.min_bytes = 1;
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, b"\x1b[?1049h\r\n\r\n");
    parser.advance(&mut term, b"abcdefg\r\n");
    let mut text = String::new();
    assert_eq!(term.append_raw_text(Line(0), &mut text), Some(true));
    term.resize(TermSize::new(9, 3));
    assert_eq!(term.append_raw_text(Line(0), &mut text), None);
    assert_eq!(text, "abcde");
}

/// Finds the bracket belonging to the one at `point` a cell at a time, as upstream does.
fn bracket_by_cells(term: &Term<VoidListener>, point: Point) -> Option<Point> {
    let start = term.grid[point].c;
    let (forward, end) = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')].iter().find_map(|&(open, close)| {
        if open == start {
            Some((true, close))
        } else {
            (close == start).then_some((false, open))
        }
    })?;
    let mut iter = term.grid.iter_from(point);
    let mut nested = 0;
    while let Some(cell) = if forward { iter.next() } else { iter.prev() } {
        if cell.c == end && nested == 0 {
            return Some(cell.point);
        } else if cell.c == start {
            nested += 1;
        } else if cell.c == end {
            nested -= 1;
        }
    }
    None
}

/// Brackets are matched in lines kept as bytes as they are in cells, past the `[` of escape
/// sequences, and searching the history keeps no cells for it.
#[test]
fn brackets_match_in_raw_lines_as_in_cells() {
    let mut rng = Rng(0x7a11_0c1d_55aa_0f0f);
    let (mut found, mut missing, mut raw_rows) = (0, 0, 0);
    for case in 0..300 {
        let columns = [2, 7, 20, 60][rng.below(4)];
        let lines = 1 + rng.below(6);
        let mut term = Term::new(Config::default(), &TermSize::new(columns, lines), VoidListener);
        term.raw.min_bytes = 1;
        let mut parser: Processor = Processor::new();
        // Few brackets of a kind in some cases, so that the search goes far.
        let sparse = 1 + rng.below(40);
        for _ in 0..1 + rng.below(4) {
            let mut bytes = Vec::new();
            for _ in 0..rng.below(40) {
                for _ in 0..rng.below(12) {
                    if rng.below(sparse) == 0 {
                        let bracket = rng.pick(&["(", ")", "[", "]", "{", "}", "<", ">"]);
                        bytes.extend_from_slice(bracket.as_bytes());
                    }
                    let other = ["ab ", "\t", "\x1b[31m", "\x1b[1;38;5;9m", "中", "é", "\x1b[0m", "x\u{301}"];
                    bytes.extend_from_slice(rng.pick(&other).as_bytes());
                }
                bytes.extend_from_slice(b"\x1b[0m\r\n");
            }
            parser.advance(&mut term, &bytes);
        }
        let grid = &term.grid;
        let mut points = Vec::new();
        for line in (grid.topmost_line().0..=grid.bottommost_line().0).map(Line) {
            raw_rows += grid.is_raw(line) as usize;
            for column in (0..columns).map(Column) {
                if "()[]{}<>".contains(grid.read_row(line, &mut Default::default())[column].c) {
                    points.push(Point::new(line, column));
                }
            }
        }
        // First every search on the bytes, then the reference, which makes the cells.
        let matches: Vec<_> = points.iter().map(|&point| term.bracket_search(point)).collect();
        for line in (grid.topmost_line().0..=grid.bottommost_line().0).map(Line) {
            if grid.is_raw(line) && !points.iter().any(|point| point.line == line) {
                assert!(grid.raw_bytes(line).is_some(), "cells kept for {line:?} in case {case}");
            }
        }
        for (&point, matched) in points.iter().zip(matches) {
            assert_eq!(matched, bracket_by_cells(&term, point), "{point:?} in case {case}");
            if matched.is_some() { found += 1 } else { missing += 1 }
        }
    }
    assert!(found > 500 && missing > 500 && raw_rows > 1000, "{found} {missing} {raw_rows}");
}

/// Komando patch: whatever a program prints, the screen can be drawn, selected and copied. Deleting
/// or inserting characters leaves halves of wide ones behind, also in the first column.
#[test]
fn odd_output_can_be_drawn_selected_and_copied() {
    use crate::index::Side;
    use crate::selection::{Selection, SelectionType};

    let mut rng = Rng(0x3c6e_f372_fe94_f82b);
    for case in 0..1500 {
        let (columns, lines) = (2 + rng.below(12), 1 + rng.below(6));
        let config = Config { scrolling_history: rng.below(3) * 10, ..Config::default() };
        let mut term = Term::new(config, &TermSize::new(columns, lines), VoidListener);
        let mut parser: Processor = Processor::new();
        for _ in 0..30 {
            let mut bytes = Vec::new();
            for _ in 0..rng.below(6) {
                token(&mut rng, term.columns(), term.screen_lines(), &mut bytes);
            }
            parser.advance(&mut term, &bytes);
            match rng.below(12) {
                0 => term.resize(TermSize::new(2 + rng.below(12), 1 + rng.below(6))),
                1 => term.scroll_display(Scroll::Delta(rng.below(9) as i32 - 4)),
                2 => term.grid_mut().restore_history(),
                3 => drop(term.grid_mut().trim_history(5)),
                _ => {},
            }
            assert!(term.grid().display_offset() <= term.history_size(), "case {case}");
            let content = term.renderable_content();
            assert!(content.cursor.point.column < term.columns(), "case {case}");
            content.display_iter.count();
            let mut point = || {
                let line = term.topmost_line() + rng.below(term.total_lines());
                let side = if rng.below(2) == 0 { Side::Left } else { Side::Right };
                (Point::new(line, Column(rng.below(term.columns()))), side)
            };
            let ((start, start_side), (end, end_side)) = (point(), point());
            for kind in [SelectionType::Simple, SelectionType::Semantic, SelectionType::Lines] {
                let mut selection = Selection::new(kind, start, start_side);
                selection.update(end, end_side);
                term.selection = Some(selection);
                let _ = term.renderable_content().selection;
                let _ = term.selection_to_string();
            }
            term.selection = None;
        }
    }
}

/// Komando patch: `CSI P` in the middle of a wide character leaves its spacer in the first column.
#[test]
fn half_a_wide_character_in_the_first_column_is_drawn_and_copied() {
    let mut term = Term::new(Config::default(), &TermSize::new(8, 2), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, "中ab\r\x1b[P".as_bytes());
    assert!(term.grid()[Line(0)][Column(0)].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(term.renderable_content().cursor.point, Point::new(Line(0), Column(0)));
    assert_eq!(term.bounds_to_string(Point::default(), Point::new(Line(0), Column(7))), "ab");
}

/// Komando patch: only lines that enter the history move a view scrolled up.
#[test]
fn a_region_scrolling_below_the_top_leaves_the_view_where_it_is() {
    let mut term = Term::new(Config::default(), &TermSize::new(8, 4), VoidListener);
    let mut parser: Processor = Processor::new();
    for i in 0..20 {
        parser.advance(&mut term, format!("{i}\r\n").as_bytes());
    }
    term.scroll_display(Scroll::Delta(5));
    parser.advance(&mut term, b"\x1b[2;4r\x1b[4;1Hx\ny\nz\x1b[2S");
    assert_eq!(term.grid().display_offset(), 5);
    parser.advance(&mut term, b"\x1b[1;3r\x1b[3;1Hx\ny\nz");
    assert_eq!(term.grid().display_offset(), 7);
}

/// Komando patch: erasing up to the cursor on the second line takes the first one too.
#[test]
fn erasing_above_the_second_line_clears_the_first() {
    let mut term = Term::new(Config::default(), &TermSize::new(4, 3), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, b"aaaa\r\nbbbb\r\ncccc\x1b[2;2H\x1b[1J");
    let text = term.bounds_to_string(Point::default(), Point::new(Line(2), Column(3)));
    assert_eq!(text, "\n  bb\ncccc");
}

/// Komando patch: without tab stops, going back a number of them doesn't look again each time. It
/// took seconds for 64 KiB of such output, with the terminal locked.
#[test]
fn going_back_tabs_without_any_ends_at_once() {
    let mut term = Term::new(Config::default(), &TermSize::new(200, 3), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, b"\x1b[3g\x1b[999C");
    let start = std::time::Instant::now();
    parser.advance(&mut term, &b"\x1b[65535Z".repeat(1000));
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "took {:?}", start.elapsed());
    assert_eq!(term.grid().cursor.point.column, Column(199));
    parser.advance(&mut term, b"\x1b[9G\x1bH\x1b[999C\x1b[65535Z");
    assert_eq!(term.grid().cursor.point.column, Column(8));
}

/// Komando patch: a link with megabytes of address isn't kept, nor cut short to another address.
#[test]
fn a_link_with_an_endless_address_is_plain_text() {
    let mut term = Term::new(Config::default(), &TermSize::new(20, 3), VoidListener);
    let mut parser: Processor = Processor::new();
    let mut link = |address: &str, id: &str| {
        let output = format!("\r\x1b]8;{id};https://a.lan/{address}\x07x\x1b]8;;\x07");
        parser.advance(&mut term, output.as_bytes());
        let cell = &term.grid()[Line(0)][Column(0)];
        assert_eq!(cell.c, 'x');
        cell.hyperlink().map(|link| link.uri().len())
    };
    assert_eq!(link(&"b".repeat(4000), ""), Some(4014));
    assert_eq!(link(&"b".repeat(1 << 20), ""), None);
    assert_eq!(link("b", &format!("id={}", "c".repeat(1 << 20))), None);
}
