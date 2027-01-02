//! Komando patch: a clear hides the Scrollback instead of erasing it, and it can come back.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::event::VoidListener;
use crate::grid::{Dimensions, Row, RowSource};
use crate::index::{Column, Line};
use crate::term::cell::Cell;
use crate::term::test::TermSize;
use crate::term::{Config, Term};
use crate::vte::ansi::Processor;

fn term(columns: usize, lines: usize, history: usize) -> (Term<VoidListener>, Processor) {
    let config = Config { scrolling_history: history, ..Config::default() };
    (Term::new(config, &TermSize::new(columns, lines), VoidListener), Processor::new())
}

fn feed(term: &mut Term<VoidListener>, parser: &mut Processor, text: &str) {
    parser.advance(term, text.as_bytes());
}

fn row(term: &Term<VoidListener>, line: i32) -> String {
    let row = &term.grid()[Line(line)];
    (0..term.columns()).map(|c| row[Column(c)].c).collect::<String>().trim_end().to_string()
}

fn print_rows(term: &mut Term<VoidListener>, parser: &mut Processor, range: std::ops::Range<usize>) {
    for i in range {
        feed(term, parser, &format!("row {i}\r\n"));
    }
}

#[test]
fn erase_display_hides_the_scrollback_until_restored() {
    let (mut term, mut p) = term(20, 4, 100);
    print_rows(&mut term, &mut p, 0..10);
    feed(&mut term, &mut p, "\x1b[H\x1b[2J$ ");
    assert_eq!(term.grid().history_size(), 0);
    assert_eq!(term.grid().hidden_history(), 10);
    assert_eq!(row(&term, 0), "$");

    print_rows(&mut term, &mut p, 10..15);
    let history = term.grid().history_size();
    assert!(history > 0);

    term.grid_mut().restore_history();
    assert_eq!(term.grid().hidden_history(), 0);
    assert_eq!(term.grid().history_size(), history + 10);
    let top = -(term.grid().history_size() as i32);
    assert_eq!(row(&term, top), "row 0");
    assert_eq!(row(&term, top + 9), "row 9");
    assert_eq!(row(&term, top + 10), "$ row 10");
}

#[test]
fn erase_scrollback_hides_it_too() {
    let (mut term, mut p) = term(20, 4, 100);
    print_rows(&mut term, &mut p, 0..10);
    feed(&mut term, &mut p, "\x1b[H\x1b[2J\x1b[3J");
    assert_eq!(term.grid().history_size(), 0);
    assert_eq!(term.grid().hidden_history(), 10);
    term.grid_mut().restore_history();
    assert_eq!(row(&term, -(term.grid().history_size() as i32)), "row 0");
}

#[test]
fn new_output_pushes_out_the_oldest_hidden_rows() {
    let (mut term, mut p) = term(20, 4, 20);
    print_rows(&mut term, &mut p, 0..30);
    feed(&mut term, &mut p, "\x1b[H\x1b[2J");
    assert_eq!(term.grid().hidden_history(), 20);
    print_rows(&mut term, &mut p, 30..42);
    assert_eq!(term.grid().history_size() + term.grid().hidden_history(), 20);
    term.grid_mut().restore_history();
    assert_eq!(term.grid().history_size(), 20);
}

#[test]
fn hidden_rows_rewrap_on_resize_and_stay_apart() {
    let (mut term, mut p) = term(10, 4, 100);
    feed(&mut term, &mut p, "abcdefghijklmno\r\n");
    print_rows(&mut term, &mut p, 0..6);
    feed(&mut term, &mut p, "\x1b[H\x1b[2Jxy");
    let hidden = term.grid().hidden_history();
    term.resize(TermSize::new(20, 4));
    // The 15 characters fit on one row now.
    assert_eq!(term.grid().hidden_history(), hidden - 1);
    term.resize(TermSize::new(5, 4));
    assert_eq!(term.grid().hidden_history(), hidden + 1);

    term.resize(TermSize::new(10, 4));
    assert_eq!(term.grid().hidden_history(), hidden);
    term.grid_mut().restore_history();
    let top = -(term.grid().history_size() as i32);
    assert_eq!(row(&term, top), "abcdefghij");
    assert_eq!(row(&term, top + 1), "klmno");
    assert_eq!(row(&term, 0), "xy");
}

#[test]
fn a_reset_erases_the_hidden_rows() {
    let (mut term, mut p) = term(20, 4, 100);
    print_rows(&mut term, &mut p, 0..10);
    feed(&mut term, &mut p, "\x1b[2J\x1bc");
    assert_eq!(term.grid().hidden_history(), 0);
}

/// Counts the rows a grid asks for, and leaves building them to it.
#[derive(Debug, Default)]
struct Asked(AtomicUsize);

impl RowSource<Cell> for Asked {
    fn take_rows(&self, _: usize, count: usize, _: usize, _: &mut Vec<Row<Cell>>) {
        self.0.fetch_add(count, Ordering::Relaxed);
    }
}

/// A program that clears the screen before it draws each frame has new rows built only for those
/// that went into the hidden history, not a whole batch every time.
#[test]
fn clearing_for_every_frame_keeps_the_spare_rows() {
    let (mut term, mut p) = term(20, 24, 10_000);
    let asked = Arc::new(Asked::default());
    term.grid_mut().set_row_source(Some(asked.clone()));
    for _ in 0..100 {
        feed(&mut term, &mut p, "\x1b[2J\x1b[H");
        print_rows(&mut term, &mut p, 0..20);
    }
    let hidden = term.grid().hidden_history();
    assert!(hidden >= 99 * 20, "{hidden}");
    let asked = asked.0.load(Ordering::Relaxed);
    assert!(asked < hidden + 2 * 1000, "{asked} rows for {hidden}");
}


/// A program that clears the screen before it draws each frame fills the hidden history with rows
/// that were on the screen, each stored in full: 400 MB in the end. They are trimmed like the
/// rest, and read the same when they come back.
#[test]
fn rows_hidden_by_a_clear_for_every_frame_are_trimmed() {
    let draw = |trim: bool| {
        let (mut term, mut p) = term(177, 24, 3_000);
        for frame in 0..200 {
            feed(&mut term, &mut p, "\x1b[H\x1b[2J");
            for i in 0..20 {
                // A link is one of the rows that can't be kept as bytes.
                let link = if i == 7 { "\x1b]8;id=a;http://a\x07a\x1b]8;;\x07" } else { "" };
                feed(&mut term, &mut p, &format!("\x1b[3{}mframe {frame}\x1b[0m row {i} {link}\r\n", i % 8));
            }
            if trim && frame % 3 == 0 {
                while term.grid_mut().trim_history(7) > 0 {}
                assert_eq!(term.grid().untrimmed_history(), 0);
            }
            term.grid().assert_raw_counts();
        }
        term
    };
    let (mut trimmed, mut full) = (draw(true), draw(false));
    assert_eq!(trimmed.grid().hidden_history(), 3_000);
    while trimmed.grid_mut().trim_history(1_000) > 0 {}
    let ((cells, raw), (all, _)) = (trimmed.grid().hidden_cells(), full.grid().hidden_cells());
    assert!(raw >= 2_800 && cells < 3_000 * 5, "{cells} cells, {raw} rows as bytes");
    assert!(all >= 3_000 * 177, "{all}");

    for term in [&mut trimmed, &mut full] {
        term.resize(TermSize::new(20, 24));
    }
    assert_eq!(trimmed.grid().untrimmed_history(), trimmed.grid().hidden_history());
    while trimmed.grid_mut().trim_history(1_000) > 0 {}
    for term in [&mut trimmed, &mut full] {
        term.grid_mut().restore_history();
    }
    assert_eq!(trimmed.grid().total_lines(), full.grid().total_lines());
    for line in (full.grid().topmost_line().0..24).map(Line) {
        assert_eq!(trimmed.grid()[line], full.grid()[line], "{line:?}");
    }
    trimmed.grid().assert_raw_counts();
}

/// The spare rows a clear keeps hold old text, colors and bytes: none of it shows again.
#[test]
fn spare_rows_kept_by_a_clear_come_back_blank() {
    let mut state = 0x1f2e_3d4c_5b6a_7988_u64;
    let mut next = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    for case in 0..200 {
        let (mut columns, mut lines, history) = (2 + next(30), 1 + next(8), [5, 60, 3000][next(3)]);
        let (mut kept, mut p) = term(columns, lines, history);
        let (mut dropped, mut q) = term(columns, lines, history);
        for step in 0..12 {
            let mut text = String::new();
            for i in 0..[3, 30, 1200][next(3)] {
                match next(12) {
                    0 => text.push_str("\x1b[44m"),
                    1 => text.push_str("\x1b[2;5H"),
                    2 if next(8) == 0 => text.push_str("\x1b[2J"),
                    3 if next(8) == 0 => text.push_str("\x1b[H\x1b[2J\x1b[3J"),
                    _ => text.push_str(&format!("\x1b[3{}mline {i} of a step\x1b[0m\r\n", i % 8)),
                }
            }
            text.push_str(["", "\x1b[2J", "\x1b[H\x1b[2J\x1b[3J"][next(3)]);
            feed(&mut kept, &mut p, &text);
            feed(&mut dropped, &mut q, &text);
            match next(6) {
                0 => {
                    (columns, lines) = (2 + next(30), 1 + next(8));
                    kept.resize(TermSize::new(columns, lines));
                    dropped.resize(TermSize::new(columns, lines));
                },
                1 => {
                    kept.grid_mut().restore_history();
                    dropped.grid_mut().restore_history();
                },
                _ => (),
            }
            dropped.grid_mut().truncate();
            let (a, b) = (kept.grid(), dropped.grid());
            assert_eq!(a.hidden_history(), b.hidden_history(), "case {case}, step {step}");
            assert_eq!(a.total_lines(), b.total_lines(), "case {case}, step {step}");
            for line in (a.topmost_line().0..=a.bottommost_line().0).map(Line) {
                assert_eq!(a[line], b[line], "{line:?}: case {case}, step {step}");
            }
            a.assert_raw_counts();
            b.assert_raw_counts();
        }
    }
}
