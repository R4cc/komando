# alacritty_terminal 0.26.0, patched for Komando

This is alacritty_terminal 0.26.0 from crates.io with local changes, used through
`[patch.crates-io]` in Komando's `Cargo.toml`, against the patched vte in `vendor/vte` (see
its `KOMANDO.md`). `komando.patch` holds the changes as a diff against the published crate.

## The change: printable ASCII written in runs

The patched vte hands `Handler::input_ascii` runs of printable ASCII (`0x20..=0x7e`).
`Term::input_ascii` writes them the way calling `Term::input` for each character would, but
row by row: for each row it reads the cursor's template once and fills the cells from the
cursor to the end of the run or the row in one loop, then moves the cursor, wrapping
(`wrapline`) where `input` would. Printable ASCII is always one cell wide, so there is no width
lookup. It leaves to `input`:

- the whole run while insert mode is on, or while the active charset is not ASCII (DEC line
  drawing, `ESC ( 0`);
- any cell that holds part of a wide character (`WIDE_CHAR` or `WIDE_CHAR_SPACER`): the run
  stops there, `input` writes that one character (clearing the wide character's other half and
  any leading spacer on the line above), and the run carries on after it.

With line wrapping off (DECAWM, `CSI ? 7 l`) and the cursor already waiting to wrap, every
character left lands on the last column, so only the last one is written (unless `ESC 8` brought
the cursor back from a narrower terminal, short of that column). Damage is recorded as
`input` records it: `input` itself only damages through `wrapline` (and the `linefeed` that can
call), the rest coming from the cursor's movement when the damage is read, and `input_ascii`
calls `wrapline` at the same points.

The change touches `src/term/mod.rs` (`Term::input_ascii` in the `Handler` impl, and the test
module declaration) and adds `src/term/komando_tests.rs`. The second change (below) touches
`src/grid/mod.rs`, `src/grid/storage.rs` and `src/grid/resize.rs`. New items are marked
`Komando patch`. The third change covers Windows PTY resource ownership (below). Rows that
store only their used cells (below) touch `src/grid/row.rs`, `src/grid/mod.rs`,
`src/grid/storage.rs`, `src/grid/tests.rs` and `src/term/cell.rs`. Lines kept as bytes (below)
add `src/grid/raw.rs` and `src/term/raw_lines.rs`, and touch `src/grid/` and `src/term/mod.rs`.
Everything else here is the published crate as it is, with `Cargo.lock`, the registry's
bookkeeping files and the reference test recordings (`tests/ref/`, 46 MB) left out.

## The change: the next recycled row is loaded ahead

Once the Scrollback is full, every new line reuses its oldest row: `Grid::scroll_up` rotates
the ring and `Row::reset` clears the row. That row was last written a whole Scrollback ago
(about 425 MB earlier with 100,000 lines of 177 columns), so it is in no CPU cache, and the
reset and the text written after it waited for main memory. After each rotation,
`Storage::prefetch_next_recycled` asks the CPU to start loading the row the next rotation
reuses (`Row::prefetch`: its occupied cells and the last one, which `reset` reads), so the
memory arrives while the current line is parsed. kitty does the same for its history buffer.

It only issues prefetch instructions, which never fault and change no state, and only with
at least 4,096 rows in the ring: smaller ones stay in the caches anyway. `Row::prefetch` is
kept out of line: inlined into `scroll_up` it made output without Scrollback about 6% slower,
although it never ran there. On other architectures than x86-64 it does nothing.

The change touches `src/grid/mod.rs` (one call in `scroll_up`), `src/grid/storage.rs` and
`src/grid/row.rs` (the two methods).

Measured with `throughput_parser_only` on Windows 11 (Ryzen 7 9800X3D), medians of 3 runs
alternating with the build without it:

| Scrollback | Before | After |
|---|---|---|
| 100,000 lines | 0.481 s | 0.341 s (1.41x) |
| 10,000 lines | 0.283 s | 0.269 s |
| 0 | 0.249 s | 0.250 s |

Over SSH (`throughput_colored_log_lines_over_ssh`, 100,000 lines of Scrollback): 0.548 s
before, 0.443 s after.

## The change: recycled rows swapped for blank ones

The prefetch hides only part of that wait: a recycled row's occupied cells are dozens of cache
lines, more than a core keeps in flight, and a CPU profile of a full Scrollback still had
`Row::prefetch` and `Row::reset` at a third of the parser's time. So once the ring holds at
least 4,096 rows (the same bound as the prefetch), `Grid::scroll_up` swaps each row it
recycles for a blank one from the row source (`Storage::recycle`) before clearing it, and the
recycled rows go back to the source, which clears them on a thread of its own
(`RowSource::exchange`). A blank row has no occupied cells, so the clearing that follows only
reads its last cell, and the row was cleared recently enough to still be in a cache. The
storage keeps the blank rows it was handed and the recycled rows to hand back (at most a
batch of each), and asks the source again when it runs out. With no row source, or none ready,
it clears the row in place as before, and while it has blank rows it prefetches the next one
instead of the next recycled row.

The swap is only a change of which allocation holds the row: a blank row is what `Row::reset`
with a default cell leaves (every cell default, no occupied cells), and the clearing that
follows gives it the cursor's background exactly as it would the recycled row. The storage
refuses blank rows of another width (from before a resize) and gives them back. A source that
hands over a row with content and no occupied cells would break this, so the trait asks for
rows as `Row::reset` leaves them; Komando's `RowPool` clears them with `Row::reset`.

The change touches `src/grid/mod.rs` (`RowSource::exchange`, single-line full-screen `scroll_up`
fast path skipping `Row::reset` when `recycle` swapped in a default-blank row and the cursor
template has the default background), `src/grid/storage.rs` (`Recycled`, `recycle`, `swap_recycled`,
`exchange`, division-free `rotate`/`rotate_up_one`/`prefetch_next_recycled`, and tail-rotating
`initialize` on large rings so growing scrollback is O(N) instead of O(N²)), `src/grid/row.rs`
(`Row::prefetch_write`), `src/term/cell.rs` (inline `set_underline_color` and branch-guarded
`Cell::reset`), and `src/term/mod.rs` (`input_ascii` fast path for untouched cells at `>= row.occ`
without `CellExtra` drop glue, `Attr::Reset` extra guard, and `damage_line` short-circuit when
`full` is already set). Only the check whether to swap is inlined into `scroll_up`; with the swap
inlined too, output without Scrollback was about 13% slower in a build without LTO, although it
never swaps.

Measured with `throughput_parser_only` on Linux (4 cores, x86-64), release profile, medians of
3 runs alternating with the build without it, MB/s:

| Scrollback | Before | After |
|---|---|---|
| 100,000 lines, filling then full | 97.7 | 110.1 (1.13x) |
| 100,000 lines, already full | 114.9 | 137.4 (1.20x) |
| 10,000 lines, filling then full | 114.6 | 136.3 (1.19x) |
| 10,000 lines, already full | 113.7 | 135.2 (1.19x) |
| 10,000 lines, accented / Cyrillic / CJK | 109.7 / 101.4 / 102.7 | 136.0 / 116.4 / 119.9 |
| 0 | 141.1 | 145.3 (unused) |

Over SSH (`throughput_colored_log_lines_over_ssh`, 100,000 lines of Scrollback, filling
then full): 1.095 s before, 0.991 s after.

## Lines kept as bytes

A line of output is about 100 bytes, but as cells it is 24 bytes for every column it uses, 2 to
4 KB. After the changes above, writing those cells was nearly all that parsing a flood cost, and
almost no line of a flood is ever looked at. So whole lines are now kept as the bytes that
printed them, and their cells are made when something first reads the row.

- **Which lines.** `src/term/raw_lines.rs` finds them. When the cursor is at the start of the
  blank bottom row and at least 1 KB of output is waiting (`RawOutput::min_bytes`),
  `Term::process_ground` hands the output to `Term::print_raw`. `scan` takes the lines up to the
  first one that does more than print: a line may hold characters that take one or two cells, SGR
  sequences, tabs (while the tab stops are the usual ones) and `CSI K` after its text, may wrap,
  and must end in CR LF. The background must be the default one wherever a row starts, since the
  terminal fills a row that scrolls in with it. Everything else, and all short output, is written
  to cells as before.
- **How they are found.** `scan` classifies 64 bytes at a time into bit masks (with AVX2 where the
  CPU has it). Adding a bit at the start of each SGR sequence to the mask of parameter bytes
  carries through the run and lands on the byte after it, which has to be `m`; what isn't part of
  a sequence takes a cell. A line that fits in its row costs one count of bits instead of a step
  per character. `scan_line` looks at the others one character at a time.
- **Where they are.** `src/grid/raw.rs`. The ring of `Storage` holds a `Slot` in place of a `Row`:
  a row, a `RawLine` (where its bytes are, the style it starts with, the cells it uses), or both
  once it was read. The bytes are copied a batch at a time into slabs of 256 KB. A slab counts the
  lines in it and is used again when there are none, so a full Scrollback allocates nothing.
- **Reading them.** `Index` on `Storage`, and so on `Grid`, returns a `Row` as ever: `decode` makes
  its cells the first time, in a `OnceCell`. `IndexMut` turns the line into a plain row. Code that
  reads the whole Scrollback once uses `Grid::read_row`, which makes the cells into a row of the
  caller's instead of leaving them all in the grid, or `Term::first_char` and `Grid::is_raw`,
  which need no cells. `Term::append_raw_text` gives a raw line's text without its cells, for
  exporting the whole Scrollback and, in `Term::bounds_to_string`, copying a selection (100,000 log
  lines in 12 ms instead of 120 ms, dev build at opt-level 2); it refuses lines with tabs. `Grid::trim_history` and
  `Grid::compact_row` drop the cells made of raw lines.
- **Rows that were cells.** Output that arrives a line at a time, wraps on the screen or has what
  `scan` doesn't take is written to cells. When `Grid::trim_history` or `Grid::compact_row`
  (with `trim`) gets to such a row, `raw_lines::encode` turns it into bytes that `decode` makes the
  same cells from: its text, and an SGR sequence wherever the style changes. The row stays cells
  if that isn't possible: links, combining characters and colored underlines, a `WRAPLINE`
  anywhere but in the last column, half a wide character. It also stays if the bytes would take
  more than half the memory its cells do. A full Scrollback of 100,000 such log lines at
  177 columns took 412 MiB until output paused, and 154 MiB trimmed; it now takes 13 MiB trimmed.
  Trimming it takes 175 ms instead of 128 ms (dev build at opt-level 2, off the UI thread, in
  stretches of 512 rows).
  `trimmed_rows_kept_as_bytes_read_the_same` compares random rows before and after.
- **Resizing** leaves a raw line that fits as it is. `Grid::rewrap_raw_lines` splits a line that
  wrapped, or no longer fits, anew without making its cells: `raw_lines::rewrap` finds where the
  new rows start in the bytes and in which style, and the bytes stay where they are. Lines with
  tabs or wide characters, with a background where a row would start, or with styled blanks at
  their end, and the cursor's own, go through the cells as before. With 60,000 JSON lines of 270
  characters (100,000 rows) narrowing from 177 to 120 columns takes 27 ms instead of 115 ms, 26 ms
  instead of 550 ms the first time (when the cells' memory has to be got from the system), and
  widening again 16 ms instead of 48 ms (dev build at opt-level 2). The Scrollback stays bytes.
  `wrapped_raw_lines_rewrap_like_cells` compares every row with the cells' way.

`Storage::swap` swaps whole slots now, so the unsafe version for `Row` is gone.

`throughput_parser_only` on Windows 11 (Ryzen 7 9800X3D), release profile, medians of 5 runs:

| Output | Before | After |
|---|---|---|
| Colored log lines, 100,000 lines of Scrollback, filling then full | 0.111 s | 0.026 s (4.3x) |
| the same, already full | 0.089 s | 0.021 s (4.2x) |
| 10,000 lines of Scrollback | 0.071 s | 0.022 s (3.3x) |
| no Scrollback | 0.058 s | 0.018 s (3.2x) |
| Log lines without colors | 0.049 s | 0.013 s (3.7x) |
| with accented / Cyrillic / CJK text | 0.099 / 0.106 / 0.095 s | 0.030 / 0.030 / 0.028 s |

A full Scrollback also takes far less memory (`throughput_scrollback_memory`, 100,000 mixed
lines): 59 MiB of heap at 177 columns where it was 415 MiB until output paused and 167 MiB once
trimmed, and 21 MiB at 350 columns (812 and 180 MiB). Halving the width of 100,000 log lines takes
1.9 ms instead of 32 ms.

`raw_lines_read_like_cells` (in `src/term/komando_tests.rs`) feeds random lines, split anywhere,
to a terminal that keeps every line it can as bytes and to one that writes each character to its
cell, through resizes, scrolling, trimming, hiding and restoring the history, and compares every
row and the slabs' counts. The tests below run both ways too. `every_classifier_finds_the_same_rows`
compares AVX2, portable and one-character-at-a-time scanning.

## Tests

`src/term/komando_tests.rs` checks that `input_ascii` leaves a `Term` exactly as `input` does:
it feeds the same bytes, in the same pieces, to one `Term` directly and to another through a
handler that forwards everything but `input_ascii` (so runs arrive one character at a time),
and compares, after every piece, the cells of every line (scrollback, alternate screen, row
occupancy), both cursors and saved cursors, modes, charset, scroll region and damage. It does
this for a list of tricky cases (runs wrapping at the last column, a wrap pending when a run
starts, DECAWM off, insert mode, DEC line drawing, REP, overwriting wide characters and their
spacers, leading spacers, pieces split inside UTF-8 and escapes, scroll regions, origin mode,
cells with extra storage, the alternate screen) and for 4000 random streams of such output at
sizes from 2 to 80 columns. One-column terminals are left out: `input` panics on a wide
character there, patched or not.

To run alacritty_terminal's own tests, including the reference tests that replay recorded
sessions and compare the grid, with the patched vte (`.gitignore` keeps the recordings out):

```sh
cp -r ~/.cargo/registry/src/index.crates.io-*/alacritty_terminal-0.26.0/tests/ref vendor/alacritty_terminal/tests/
cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --config "patch.crates-io.vte.path='$PWD/vendor/vte'"
rm vendor/alacritty_terminal/Cargo.lock
```

## Why runs of ASCII

Parsing is most of what a fast stream of output costs. `throughput_parser_only` (one million
colored log lines, 130 MB, fed straight into a 177 x 42 terminal) on a 4-core Linux VM, median
of 6 interleaved runs each, with another build running alongside:

| Scrollback | Before | After |
|---|---|---|
| 100,000 lines | 56.9 MB/s | 77.4 MB/s (1.36x) |
| 10,000 lines | 72.2 MB/s | 107.2 MB/s (1.49x) |
| 0 | 81.7 MB/s | 132.5 MB/s (1.62x) |

Other output, through alacritty_terminal and vte alone (177 x 42, 10,000 lines of scrollback,
best of 5 passes, median of 3 interleaved runs), before and after:

| Output | Before | After |
|---|---|---|
| Plain ASCII lines, 100 characters | 68.7 MB/s | 135.2 MB/s |
| `ls --color`-like lines | 68.5 MB/s | 81.8 MB/s |
| Full-screen redraws (cursor moves, colors) | 97.7 MB/s | 202.6 MB/s |
| Lines mostly of other UTF-8 (box drawing, Cyrillic, accents) | 83.2 MB/s | 92.9 MB/s |
| CJK lines | 84.3 MB/s | 86.3 MB/s |

Text that is not ASCII is no slower.

## The second change: new history rows from a row source

Every history row is a full-width `Row<Cell>` (24-byte cells: about 4.2 KB at 177 columns).
While the history grows, `Storage::initialize` allocates and default-fills new rows 1,000 at a
time, on the thread that parses output and with the terminal locked; once the history is full,
rows are only rotated and reused. The allocations, and the fresh memory pages they touch, made
a filling history much slower than a full one.

A grid can now be given a `RowSource` (`Grid::set_row_source`), which hands over fresh rows
built elsewhere; Komando's is `src/session/row_pool.rs`, which builds them on a worker thread.
`Storage::initialize` asks the source for the rows it is about to add, only in the branch where
it grows its buffer (in an out-of-line, cold function, so the per-line path is unchanged), and
builds whatever it doesn't get with `Row::new` as before. It throws everything it was handed
away, and builds every row itself, if the source handed over more rows than asked for or any
row of another width. The source is told how many more rows the grid may still ask for
(`rows_left`; zero once the history is full), and is told again, asking for nothing, after
`Grid::resize` and `Grid::update_history` (a change of the history's size). Without a source,
nothing changes.

The grid holds the source as `Arc<dyn RowSource<T>>`, which must be `Send + Sync`; it is left
out of serialization, and `Storage`'s own tests set it to `None`.

Komando's tests (`src/session/row_pool.rs`) check that a terminal taking its rows from the pool
has the same grid as one building them itself, through a history that fills, is resized while
the pool holds rows, overflows, is cleared (`ESC [3J`), shrinks and grows with the Scrollback
setting, and is reset (`ESC c`); that the grid refuses rows of another width or too many; and
that the pool empties and its thread stops once the history is full, the terminal is dropped,
or output stops.

Measured on Windows 11 (bare metal), `throughput_parser_only` and the time for the first
100,000 lines (while the history fills) and the next 900,000 lines (once it's full), 177 x 42,
median of 8 interleaved runs each:

| Scrollback | Before | After |
|---|---|---|
| 100,000 lines, whole run | 0.478 s | 0.434 s |
| 100,000 lines, first 100,000 lines | 0.070 s | 0.037 s |
| 100,000 lines, next 900,000 lines | 0.399 s | 0.395 s |
| 10,000 lines, whole run | 0.290 s | 0.282 s |
| 0 (no source is set) | 0.255 s | 0.256 s |

## The change: Windows PTY resource ownership

`src/tty/windows/conpty.rs` now owns the pseudo-console immediately after creation,
keeps the pipe ends in RAII wrappers, deletes initialized process attribute lists, and
closes both handles returned by `CreateProcessW`, and loads `conpty.dll` with
`LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_APPLICATION_DIR)` so CWD and `PATH` are never
searched. A failed pseudo-console creation returns
an error instead of panicking. Failed shell launches previously leaked five native handles
per attempt, and successful launches also retained pipe, process and thread handles.

`src/tty/windows/child.rs` duplicates the borrowed process handle for the exit watcher's
lifetime. The watcher owns the callback context as a raw pointer (`Box::into_raw`, reclaimed
in `Drop` after `UnregisterWaitEx` completes, avoiding `Box` aliasing UB) and cancels its wait
synchronously before freeing that context and closing its handle, including when the shell is
closed before it exits. This prevents callback races and releases contexts whose callbacks never run.
If the child exits before the event loop registers interest, registration replays the exit
wakeup; otherwise short-lived shells can keep a session waiting forever despite having
already exited. A Windows regression test delays registration until after the child exits
and checks that the session reports its exit and preserves its final output.

Komando's Windows tests in `src/session/local.rs` check handle counts in an isolated process
after repeated failed and successful launches, and run cmd and PowerShell through the
actual session event loop to check final output and exit notification.

## Rows that store only their used cells

Every row used to store all its cells: 24 bytes each, 4.2 KB at 177 columns, whether the line
held 3 characters or 177. A full Scrollback of 100,000 mixed log lines at 177 columns used
38% of its cells and took 414 MiB; at 350 columns, 21% and 812 MiB.

`Row` (`src/grid/row.rs`) now has a logical width, `len`, apart from the cells it stores,
`inner`. The cells past `inner.len()` are blank: `GridCell::blank()`, the cell `Default` makes
(`Cell`'s is a static, `BLANK`). Reads go by the logical width: `len`, `Index<Column>`, `iter`
(the `Cells` iterator), `last` and `==` read the cells not stored as blank. Writes store first:
`IndexMut`, `as_mut_slice_and_occ`, `cells_mut`, `last_mut`, `append`, `reset` and the mutable
slices extend `inner` to the full width before they write (`store_all`, cold and out of line).
Read-only slices (`row[..]`) reach only the stored cells; `Row::cells` names that, and
`LineLength` reads it. Komando's own readers either iterate (`iter`) or read `cells()` and treat
what is past it as blank.

- `Row::trim` drops a row's blank tail, copying the cells it keeps into an allocation of
  exactly their size (shrinking in place left the heap's holes behind: the process kept twice
  the heap). It leaves rows of fewer than 16 blank cells alone, and any tail that isn't the
  default blank: colored backgrounds, `WRAPLINE`, spacers.
- `Row::grow` only raises `len`: widening a full Scrollback no longer copies every row into a
  bigger allocation. A row ending in anything but a default blank (a colored blank tail) has
  its `occ` raised to its old width first, since `reset` takes every cell past `occ` to match
  the last one. Komando's `occupied` did this when it reserved the width.
- `Grid::trim_history(max_rows)` trims up to `max_rows` of the rows that entered the history
  (those it can't keep as bytes, see "Lines kept as bytes")
  since the last pass, oldest first, and returns how many are left. The scroll paths only count
  them (`note_new_history`, an add), so output is parsed as fast as before.
- Serialized rows read without `len` (the reference test recordings) take their stored width.

Trimming every row as it enters the history would make parsing 5 to 9 times slower: a row
allocated and freed per line costs 0.5 to 0.8 us, against about 0.26 us to parse the line.
Komando trims only once output pauses (`trim_scrollback` in `src/session/mod.rs`, run off the
UI thread 500 ms after the last output, in stretches of 512 rows, given up when more output
arrives). A trimmed row that is recycled has to be stored in full again; Komando's row pool
builds a new row for it on its worker thread rather than growing it.

Measured with `throughput_scrollback_memory`, dev build on Linux, 100,000 lines and 42 on
screen:

| | 177 columns | 350 columns |
|---|---|---|
| Heap, full | 414 MiB | 812 MiB |
| Heap, trimmed | 166 MiB | 180 MiB |
| Process, after trimming settles | 182 MiB | 171 MiB |
| Trimming, all rows | 121 ms | 241 ms |
| One column wider, before | 284 ms | 436 ms |
| One column wider, after (trimmed rows) | 37 ms | 7 ms |

While output keeps coming, rows are full width until it pauses, so a flood peaks as before.
`throughput_parser_only` (same build, 3 runs interleaved with the unpatched one) parses as fast
as before: 1,000,000 lines took 0.46 s into a filling 100,000-line Scrollback (0.45 to 0.48 s
before), 0.26 s once it was full (0.26 to 0.28 s), 0.27 s with 10,000 lines (0.28 s). The same
lines right after a trimming pass took 0.42 to 0.45 s: the first 100,000 recycle trimmed rows,
and output parsed faster than the row pool rebuilds them leaves the parser to store them itself.
Output over SSH (about 100,000 lines a second) leaves the pool time to keep up.

`trimmed_row_reads_as_before` (in `src/grid/tests.rs`) covers a trimmed row's reads, writes,
resets, growing, shrinking and splitting. `trimmed_history_reads_like_a_full_one` (in
`src/term/komando_tests.rs`) feeds mixed output to a terminal that trims as it goes and to one
that doesn't, at widths 13 to 80 with resizes in between, and compares every row. Komando's
`resizing_keeps_every_cell_the_terminal_would_keep` and `the_grid_is_the_same_with_the_pool`
compare whole terminals through resizes and recycling.

## Narrowing rows during divider drags

`Row::shrink` in `src/grid/row.rs` checks the cells being removed before splitting them
into a new vector. If they are all empty, it truncates the existing vector in place. The
upstream operation allocated and then immediately freed a temporary vector for every such
row, repeated across the entire Scrollback for each SFTP divider movement. Nonempty tails
still use the upstream split/trim behavior; the emptiness predicate, retained cells and
occupancy limit are unchanged.

Komando's `narrowing_rows_matches_the_original_tail_split` checks this operation against
the original algorithm over rows containing links, colored backgrounds, styled spaces,
combining characters, wide characters and wrapped text, then checks their reset behavior.
`throughput_sftp_divider_resize` measures narrowing and widening with 56,000 log rows.
Full text reflow still runs on the UI thread.

## Copying a line that wraps a wide character

When a wide character doesn't fit at the end of a line, a leading spacer takes the last cell
and the character goes to the start of the next line. `Term::line_to_string` (in
`src/term/mod.rs`) adds that character to the copied line, but upstream read it from the line
*above* (`line - 1`): the copy got another line's first character, and on the topmost line
of the Scrollback the index was past the grid and panicked. It now reads the next line, and
only when there is one. Komando copies through it for a selection and, for rows with a tab,
for Copy output; `a_wrapped_wide_character_is_copied_from_the_next_line` here and Komando's
`copying_a_row_that_wraps_a_wide_character` cover both. Found by Komando's fuzzer.

## Titles kept short

A title comes from an OSC, which vte takes up to 4 MiB long, and `CSI 22 t` pushes a copy of
the current title onto a stack 4,096 deep: a program printing one long title and pushing it
again and again would make the terminal hold 16 GiB. `Term::set_title` now keeps the first
1,024 characters (`TITLE_MAX_CHARS`), so the stack holds at most a few MiB. Komando's
`a_long_title_is_cut_short_and_its_copies_stay_small` covers it.

## Combining characters kept in a cell

Combining characters don't move the cursor, so output made only of them grew one cell without
end. `Cell::push_zerowidth` keeps the first 32 (`MAX_ZEROWIDTH`), well above what written
languages and emoji use. `a_cell_keeps_a_bounded_number_of_combining_characters` covers it.

## Matching brackets in raw lines

Double-clicking a bracket selects up to the one that belongs to it. `Selection::to_range` looks for
it again for every frame drawn, and without a match `Term::bracket_search` went through the whole
Scrollback a cell at a time, which also made and kept the cells of every raw line. It now
looks for the two brackets in the bytes of raw lines (`Brackets::close_in_raw` in
`src/term/search.rs`), passing over the `[` of escape sequences, and only reads the cells of the row
that has the match, and of rows kept as cells. With 100,000 colored log lines and no match, a
frame's search takes 2.9 ms instead of 141 ms (dev build at opt-level 3); the first one took about
440 ms, when it made the cells. `brackets_match_in_raw_lines_as_in_cells` compares it with
upstream's loop on random output.

## Raw lines in runs of one style

`Term::raw_runs` hands over a raw line's text in pieces of one style, without its cells, for Komando's
copy with colors. Like `append_raw_text` it refuses lines with tabs. `raw_lines_read_like_cells`
compares the pieces with the cells.

## Tagging a cell

A reused row is cleared of links and combining characters only if the terminal ever had any
(`grid_has_extra`). `Term::set_cell_hyperlink`, for Komando's Command Marks, notes that it does.
Set through `grid_mut`, a mark stayed on its row and showed up on a line of output later.

## Spare rows kept when the screen is cleared

`ESC [2J` moves the screen into the history and hides it (`Grid::hide_history`).
`Storage::take_history` dropped the spare rows past the history's end while at it, so a program
that clears the normal screen before each frame had `Storage::initialize` build 1,000 new rows (4 MB
at 177 columns) for each of them. It now keeps up to `MAX_CACHE_SIZE` spare rows, as
`Storage::shrink_lines` always did, and only the rows that went into the hidden history have to be
replaced. Every path that brings a spare row into use already cleared it. A 21-row frame after
`ESC [2J ESC [H` takes 0.18 ms instead of 1.3 ms, and with `ESC [3J` too 0.07 ms instead of 1.1 ms
(177 columns, no row source, dev build at opt-level 3).
`clearing_for_every_frame_keeps_the_spare_rows` counts the rows asked for, and
`spare_rows_kept_by_a_clear_come_back_blank` compares a terminal with one whose spare rows are
dropped after every step.

## Spare rows added as they are needed, and given back

The first line that scrolled added `MAX_CACHE_SIZE` (1,000) full-width rows to the ring, 4 MB at 177
columns, and so did every row a taller window added, to the alternate screen too, which has no
history. `Storage::initialize` now adds as many rows as there are, at least 64 and at most 1,000, and
`grow_visible_lines` just those needed. Once `trim_history` is through all rows, output having paused,
`Storage::drop_spare_rows` gives back all but 64 of the spare ones. A terminal that showed 60 short
lines holds 0.8 MB instead of 6.6 MB (with the smaller sync buffer in `vendor/vte`), and 200,000
lines through cells take as long as before.

The PTY thread's read buffer is 256 KiB on the heap instead of 1 MiB on its stack, all of which was
touched as the thread started. The ConPTY pipes keep their 1 MiB.

## Hidden rows are trimmed too

The rows a clear hides (`Grid::hide_history`) left the history as they were, and `trim_history` only
went through the history. A program that clears the normal screen for every frame (`clear` in a shell
loop) so filled the hidden history with full-width rows: 100,000 rows of 177 columns took 405 MiB.
`untrimmed_hidden` now counts the newest hidden rows still to be trimmed, `trim_history` goes through
them first, and `untrimmed_history` includes them. The same rows take about 10 MiB as bytes, and
trimming after each 40-row frame takes 24 us. Rewrapping the hidden rows has all of them trimmed again.
`rows_hidden_by_a_clear_for_every_frame_are_trimmed` covers it.

## Half a wide character in the first column

`CSI P` with the cursor on a wide character moves its spacer into the character's column. In the first
column there is no cell before the spacer, which upstream took for granted when it drew the cursor
(`RenderableCursor::new`), copied (`line_to_string`) and widened a point (`expand_wide`): the column
wrapped around and reading the cell panicked, so `中`, `CR`, `CSI P` ended the app. They now stay
in the first column. `odd_output_can_be_drawn_selected_and_copied` draws, selects and copies random
output, which the other random tests only compare.

## A view scrolled up stays put when a region scrolls

`Grid::scroll_up` raised the display offset for every line scrolled, also in a region that doesn't start
at the top, whose lines don't enter the history. The view crept up, past the oldest line in the end.
It is raised only with the history now.

## Smaller fixes

- `CSI 1 J` on the second line clears the first one too; upstream's check was off by one.
- `CSI Ps Z` stops once there is no tab stop to the left. With none at all it looked through the row up
  to 65,535 times, 3 ms for 8 bytes of output.
- `Term::set_hyperlink` takes no address or id longer than 8 KiB (`HYPERLINK_MAX_BYTES`): each link in
  the history is kept, and each may be as long as an OSC, 4 MiB.

## Updating alacritty_terminal

Copy the new release's crate source over this folder (leaving out `Cargo.lock`, `.cargo-ok`,
`.cargo_vcs_info.json` and `tests/ref/`), apply `komando.patch` with `patch -p1` (or redo the
change by hand where it no longer applies), regenerate the patch with
`diff -ruN a/src b/src > vendor/alacritty_terminal/komando.patch` (`a` the crate source, `b`
this folder), and update `vendor/vte` to the vte version it depends on. Then check
`Term::input` and `write_at_cursor` for changes `input_ascii` must follow (anything new that
`input` does for a one-cell character outside insert mode and the DEC charset), check that
`Storage::initialize` is still the only place new history rows are built, that every new
way of writing a `Row`'s cells stores them first and every new scroll path into the history
calls `note_new_history`, that `raw_lines` still treats SGR and character widths as `vte` and
`Term::input` do, run the tests
above, and compare `throughput_parser_only` before and after. If alacritty_terminal gains a
batched input path of its own, use that and drop the patch.
