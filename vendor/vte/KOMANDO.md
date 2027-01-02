# vte 0.15.0, patched for Komando

This is vte 0.15.0 from crates.io with the changes below, used through `[patch.crates-io]` in
Komando's `Cargo.toml` (alacritty_terminal's dependency on vte resolves to it too).
`komando.patch` holds the changes as a diff against the published crate. The first goes with the
change to `vendor/alacritty_terminal` (see its `KOMANDO.md`): neither does much without the other.

## The change: printable ASCII in runs

vte already finds the next ESC with `memchr` and checks the text before it as UTF-8 in one go,
but then hands it to the terminal one character at a time: `Perform::print(c)` per character,
which the `ansi` module turns into `Handler::input(c)`, and alacritty_terminal's `Term::input`
(not inlined) looks up the character's width, checks wrapping, insert mode and the charset,
and copies the cursor's template into the cell, for every character.

The patch adds, the way Ghostty's stream hands its handler printable spans:

- `Perform::print_ascii(&str)`: a run of printable ASCII (`0x20..=0x7e`). The parser's ground
  state (`ground_dispatch` in `lib.rs`) now splits text into maximal runs of printable ASCII,
  passed to `print_ascii` in one call, and everything else, dispatched one character at a time
  exactly as before (controls to `execute`, other characters to `print`). The default
  `print_ascii` calls `print` for each character, so any other `Perform` behaves as before.
- `ansi::Handler::input_ascii(&str)`: the same for the `ansi` handler. The `ansi` performer
  passes the run on and sets the character REP (`CSI b`) repeats to the run's last character,
  as `print` would have. The default calls `input` for each character.

Only bytes that are already in the ground state are split differently. Escape sequences,
UTF-8 split across `advance` calls and invalid UTF-8 go through the same code as before, and
`advance_until_terminated` still stops at the same places (it checks after each escape or
ground chunk, never inside one). A run can be cut short by the end of an `advance` call; that
only means two calls instead of one.

The change touches `src/lib.rs` (`ground_dispatch`, a helper `is_printable_ascii`, the new
`Perform` method, tests) and `src/ansi.rs` (the new `Handler` method, the performer's
`print_ascii`, tests). New items and tests are marked `Komando patch`. Everything else here is
the published crate as it is, with `Cargo.lock` and the registry's bookkeeping files left out.

## Tests

`cargo test --manifest-path vendor/vte/Cargo.toml --all-features` runs vte's own tests and the
patch's (it writes a `Cargo.lock` there, which vte's `.gitignore` leaves out):

- `print_ascii_runs`, `input_ascii_runs_and_repeat`, `input_ascii_default_calls_input`: what
  reaches the performer and handler, REP after a run, and the defaults.
- `ground_dispatch_matches_upstream`: the patched `ground_dispatch` against a copy of vte
  0.15.0's on random text (escapes, controls, C1, valid and invalid UTF-8).
- `print_ascii_matches_print_however_split`: random bytes fed whole, in random pieces and one
  byte at a time give the same events.

- `csi_fast_path_matches_state_machine`: CSI-heavy random bytes (subparameters, more than 32
  parameters, numbers past 65535, private markers, intermediates, controls, ESC and DEL inside
  sequences, sequences cut off) fed whole and in random pieces give the same events as one byte
  at a time, which never takes the fast path.
- `character_after_split_utf8_is_kept`: the UTF-8 fix below.
- `oversized_osc_is_dropped_and_bounded`: the OSC size fix below.

What this does to the grid is tested in `vendor/alacritty_terminal`.

## The change: simple CSI sequences in one go

Nearly every color change is a CSI sequence of digits and `;` (`ESC [ 3 1 m`), and colored log
lines carry several of them each. The state machine takes every byte of one through
`change_state` and a state's `match`. When the parser is in the escape state and the next byte
is `[`, `advance_csi_fast` looks for the end of the parameters (digits, `;` and `:`) in the bytes
it has. If a final byte (`0x40..=0x7e`) follows them there, it takes the same actions the state
machine would (`reset_params`, `action_paramnext` / `action_param` / `action_subparam`,
`action_csi_dispatch`) in one loop. Anything else, such as private markers, intermediates,
controls, ESC or DEL inside the sequence, or a sequence cut off by the end of the bytes, goes
through the state machine as before. `advance` and `advance_until_terminated` both use it. The
latter checks `terminated` after the whole sequence, where the state machine also first could:
only the final byte's dispatch can end it.

Measured with `throughput_parser_only` (1,000,000 colored log lines, medians of 3 runs
alternating with the build without it): 0.750 → 0.678 s without Scrollback, 0.907 → 0.863 s
with 10,000 lines and 1.272 → 1.233 s with 100,000, and 3–6% on log lines with accented,
Cyrillic and CJK text.

## The change: printable ASCII found in one pass, ground fast loop and single-parameter SGR

In the ground state, `advance_ground` previously found the next ESC with `memchr`, checked the
bytes before it as UTF-8, and `ground_dispatch` then split them into runs of printable ASCII.
`advance_ground` now stays in a tight ground loop for printable ASCII runs (scanned 8 bytes at a
time with SWAR in `scan_printable_ascii`), C0 controls (`\r`, `\n`, `\t`, etc., dispatched directly
to `execute` without `memchr` or UTF-8 validation), and simple CSI sequences (`ESC [` handled
directly via `advance_csi_fast` without `State::Escape` round-trips or double `reset_params`).
Single-parameter SGR sequences (`ESC [ <digits> m`, including `ESC [ m`) are parsed in registers
and dispatched via `Perform::csi_sgr_single` (whose default delegates to `csi_dispatch`, and
`ansi::Performer` maps directly through `attr_from_single_sgr`) without touching `self.params`.
Anything else (non-ASCII UTF-8, `0x7F`, private markers, intermediates, or sequences split across
`advance` calls) falls through to the existing paths unchanged. `advance_until_terminated` still
checks `terminated()` after every CSI dispatch.

The change touches `src/lib.rs` (`advance_ground`, `advance_csi_fast`, `scan_printable_ascii`,
`Perform::csi_sgr_single`, `scan_printable_ascii_exhaustive`) and `src/ansi.rs`
(`Performer::csi_sgr_single`, `attr_from_single_sgr`, `single_sgr_matches_general_sgr`).

Measured with `throughput_parser_only` (1,000,000 colored log lines, 4-core Linux box,
release profile, medians of 3 runs alternating with the build without it), MB/s:

| Scrollback | Before | After |
|---|---|---|
| 0 | 143.2 | 161.7 (1.13x) |
| 10,000 lines | 135.8 | 153.6 (1.13x) |
| 10,000 lines, already full | 133.7 | 153.0 (1.14x) |
| 100,000 lines | 113.0 | 119.4 |
| 100,000 lines, already full | 137.8 | 151.1 (1.10x) |
| accented / Cyrillic / CJK | 136.9 / 115.6 / 119.3 | 143.1 / 119.6 / 124.3 |

## The change: the terminal takes ground-state output itself

`advance_ground` first offers its bytes to `Perform::process_ground`, which the `ansi` performer
passes to `Handler::process_ground`. It returns how many bytes it took and the last character for
REP; the default takes none, and then the loop above runs. alacritty_terminal's
`Term::process_ground` writes whole runs of text, colors and newlines there, or keeps whole lines
as bytes (see "Lines kept as bytes" in its `KOMANDO.md`).

It can refuse in the middle of a line, for example while the cursor waits to wrap. The loop
therefore returns after every newline, which leaves the cursor where `process_ground` can start
again. Without that, one such line kept the rest of the chunk (up to 128 KiB) in the loop.
`wrapped_line_reenters_raw_lines_in_same_chunk` in `vendor/alacritty_terminal` covers it.

## The fix: a character after a split UTF-8 character was lost

When a UTF-8 character is split across two `advance` calls, `advance_partial_utf8` copies up to
three of the next bytes to complete it. If those hold the rest of the character, a whole
character after it and the start of another one (`é` split, then `a` and the first byte of
another `é`), vte 0.15.0 printed the first character but returned the length of both, so the `a`
was skipped. It now returns the first character's length, as the branch above it already did.

## The fix: an unterminated OSC string grew without bound

With the `std` feature (which Komando uses), vte keeps an Operating System Command in a `Vec`
that grows for as long as the string lasts; only the `no_std` buffer has a size. A server that
sends `ESC ]` and then never sends BEL, ST or CAN filled the client's memory, taking every
session down with it. Now an OSC stops collecting at `MAX_OSC_RAW_STD` (4 MiB, room for an OSC 52
copy of about 3 MB of text). An OSC that passes it is dropped when it ends rather than dispatched
cut short (a truncated title or clipboard copy would be wrong), and a buffer that grew past
64 KiB is released afterwards. Tested by `oversized_osc_is_dropped_and_bounded`. Keep this
when updating unless vte bounds the `std` buffer itself.

## The change: the synchronized update buffer grows when it is used

Every `Processor` reserved 2 MiB for synchronized updates (`CSI ? 2026 h`), which most programs never
send. The buffer starts empty now and keeps the size it grew to. How much is taken at most is
checked against its length, as before.

## The change: unknown OSCs are only formatted for the log

`osc_dispatch` wrote every byte of an OSC it doesn't know into a string for `debug!`, whether that was
logged or not. Shells send such OSCs with every prompt (7, 133), and an inline image (1337) is
megabytes: 4 MB took 43 ms, with the terminal locked, and takes 12 ms now.

## Why

See `vendor/alacritty_terminal/KOMANDO.md` for the measurements: together the two changes
parse colored log output about 1.4 to 1.6 times as fast as stock vte and alacritty_terminal.

## Updating vte

Copy the new release's crate source over this folder (leaving out `Cargo.lock`,
`.cargo-ok` and `.cargo_vcs_info.json`), apply `komando.patch` with `patch -p1` (or redo the
change by hand where it no longer applies: it is small), regenerate the patch with
`diff -ruN a/src b/src > vendor/vte/komando.patch` (`a` the crate source, `b` this folder), run
the tests above and those in `vendor/alacritty_terminal`, and compare `throughput_parser_only`
before and after (see `docs/development.md`). alacritty_terminal must still depend on the same
vte version, or the patch for it won't apply; `Cargo.lock` should list one `vte` package
without a `source`. If vte gains a way to hand over runs of text of its own, use that and drop
the run part of the patch. Drop the UTF-8 fix once a release has it.
