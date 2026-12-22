# Benchmarks

The numbers in the README, how they were measured, and their limits.

## Komando after 1.0.0-rc4 (2026-12-22)

Only Komando was measured again, at `bd9ee92` on `develop`: 1.0.0-rc4, with floods of output kept
as bytes until something reads them and SSH packets received without copies. The PC, server,
settings and scripts are those of [2026-12-11](#komando-100-rc1-windows-terminal-tabby-and-mobaxterm-2026-12-11),
whose figures for the other applications the README still shows.

| Metric | Komando, 2026-12-22 | Komando, 2026-12-11 |
|---|---:|---:|
| 1,000,000 colored log lines, median of 10 | **0.178 s** (0.170–0.218 s) | 0.205 s (0.198–0.247 s) |
| Throughput, median | **568 MB/s** | 491 MB/s |
| Memory, 1 idle SSH Session, 15 samples | 23.0 MB (23.0–23.3 MB) | 22.2 MB |
| Memory, 10 idle SSH Sessions, 15 samples | 31.0 MB (30.9–31.7 MB) | 30.4 MB |

- **The PC was less quiet** than on 2026-12-11: other programs were open. As a control, Komando
  built from the commit before these changes was run in between, and took 0.212 and 0.215 s for the
  log lines (medians of 10), so about 4 % longer than on 2026-12-11. It used the same memory with one
  Session and 31.7 MB with ten.
- **Startup** is still the 2026-12-11 trial. Nothing about it changed, and on 2026-12-22 launches varied
  from 139 to 190 ms, for the control as much as for the new build.
- **The server is most of what is left.** AsyncSSH encrypts and sends on one Python thread, so this
  benchmark shows little of what Komando gained. `tests/throughput.rs` shows more, in medians of the
  same two builds, taken in turns:

| 1,000,000 log lines | Before | After |
|---|---:|---:|
| Colored, from a server that encrypted them ahead: Komando's share alone | 0.173 s | 0.063 s (2.7×) |
| Without colors, the same | 0.144 s | 0.044 s (3.2×) |
| Colored, from russh's server in the test | 0.158 s | 0.072 s (2.2×) |
| Without colors, the same | 0.139 s | 0.056 s (2.5×) |
| Colored, from an AsyncSSH server, without the app around it | 0.233 s | 0.186 s (1.3×) |
| Colored, only parsed, into a full Scrollback of 100,000 lines | 0.089 s | 0.021 s (4.2×) |
| Without colors, only parsed, 10,000 lines of Scrollback | 0.049 s | 0.013 s (3.7×) |

The [raw trials and medians](performance/2026-12-22/results.json), with the other applications'
earlier ones, the [versions and hashes](performance/2026-12-22/environment.json) and the
[scripts](performance/2026-12-22/compare.py) are included. To repeat it, follow
[Reproduce](#reproduce) with the scripts in `performance/2026-12-22`, `komando` alone, and
`target/benchmark-2026-12-22`.

## Komando 1.0.0-rc1, Windows Terminal, Tabby and MobaXterm (2026-12-11)

Komando and MobaXterm were measured on 2026-12-11. Windows Terminal's and Tabby's startup and
memory were not measured again: those figures are the 2026-11-27 trials, on the same machine
with the same SSH server, terminal grid, Scrollback length and scripts. Throughput was measured
again for all four on 2026-12-11, in one sitting after Komando's throughput fix (see
[Throughput in 1.0.0-rc1](#throughput-in-100-rc1)). MobaXterm's font size and Scrollback differ,
see [MobaXterm](#mobaxterm):

| Application | Build measured |
|---|---|
| Komando | 1.0.0-rc1 with its throughput fix, built with `cargo build --release --locked` at `63e79f2` on `develop`: the `v1.0.0-rc1` tag, a commit that changes only tests, CI and how one error is boxed, and the fix |
| Windows Terminal + OpenSSH | Windows Terminal 1.25.3131.0 (official portable build) running the `ssh.exe` that ships with Windows (OpenSSH for Windows 9.5p2) |
| Tabby | 1.0.238, installed |
| MobaXterm | Home Edition 26.6 (26.6.0.5560), installed. Its `MobaXterm.exe` is the same file as the portable `MobaXterm_Personal_26.6.exe` |

The [raw trials and computed medians](performance/2026-12-11/results.json),
[versions, source revision and executable hashes](performance/2026-12-11/environment.json) and
[scripts](performance/2026-12-11/compare.py) are included. Lower is better in every row except
throughput in MB/s. Ranges are the fastest and slowest single sample.

### Machine

| | |
|---|---|
| OS | Windows 11 Pro, build 26300 |
| CPU | AMD Ryzen 7 9800X3D (8 cores) |
| GPU | NVIDIA GeForce RTX 5070 Ti |
| RAM | 32 GB |
| Display | 2560 × 1440 at 100 % scale |

### Results

| Metric | Komando | Windows Terminal + OpenSSH | Tabby | MobaXterm |
|---|---:|---:|---:|---:|
| Warm launch to visible window, median of 10 | **141 ms** | 233 ms | 705 ms | 390 ms |
| Range | 140–156 ms | 217–246 ms | 680–715 ms | 386–1,300 ms |
| Memory, 1 idle SSH Session | **22.2 MB** | 31.5 MB | 319.7 MB | 70.2 MB |
| Range, 15 samples | 22.1–22.3 MB | 31.4–31.8 MB | 318.8–320.8 MB | 70.0–70.3 MB |
| Memory, 10 idle SSH Sessions | **30.4 MB** | 131.6 MB | 383.8 MB | 112.3 MB |
| Range, 15 samples | 30.1–30.8 MB | 130.3–132.4 MB | 378.3–386.0 MB | 112.1–112.6 MB |
| Processes, 1 / 10 Sessions | **1 / 1** | 3 / 21 | 5 / 5 | 7 / 16 |
| 1,000,000 colored log lines, median of 10 | **0.205 s** | 1.290 s | 3.628 s | 42.23 s |
| Range | 0.198–0.247 s | 1.256–1.441 s | 3.542–3.796 s | 41.47–45.63 s |
| Throughput, median | **491 MB/s** | 78.1 MB/s | 27.8 MB/s | 2.4 MB/s |

Windows Terminal's and Tabby's startup and memory are from 2026-11-27; all throughput and
everything for Komando and MobaXterm is from 2026-12-11.

Against 0.9.2, Komando opens its window 13 ms sooner, uses 7.5 MB less with one Session and
6.1 MB less with ten, and prints the million log lines 1.5 times as fast (0.205 s against
0.317 s). Windows Terminal's throughput is faster than on 2026-11-27 (1.290 s against 1.410 s),
and Tabby's about the same (3.628 s against 3.669 s). Komando's earlier figures are in
[Earlier comparison: Komando 0.9.2](#earlier-comparison-komando-092).

With one Session Komando and Windows Terminal use about the same memory; each further
Windows Terminal tab adds an `OpenConsole.exe` and an `ssh.exe`, about 11 MB, where a further
Komando Session adds under 1 MB.

MobaXterm starts its X server, `XWin_MobaX.exe`, by default: 24 MB of the 70.2 MB with one
Session. Each further Session adds a `MoTTY.exe` (about 3.3 MB) and grows `MobaXterm.exe` by
about 1.4 MB. Its first timed launch took 1,300 ms and the other nine 386–434 ms. Its first six
throughput runs took 41.5–42.8 s and the last four 44.4–45.6 s. MobaXterm's figures are lower
than on 2026-11-28 (676 ms, 95.9 MB and 139.7 MB), when a second display at 125 % scale was the
primary display; its X server then used 50 MB.

### Throughput in 1.0.0-rc1

The tagged 1.0.0-rc1 printed the million log lines in 0.487 s (0.348–0.626 s), slower than
0.9.2's 0.317 s, and a second trial took 0.454–0.866 s. The cause is in 0.11.1: its faster SSH
transport and parser made Komando idle while waiting for output, and then the shell window's
pacing, which keeps the window at 8 MiB on a fast link and had russh top it up after every
eighth used, kept the whole window on its way. The asyncssh server then stalled for a timer
tick (15 ms) every few megabytes. Since `63e79f2`, on a link whose own round trip is under
10 ms, the window is topped up once half of it is used, as russh does by default. In
`tests/throughput.rs` against the same server, 1,000,000 log lines took 0.462 s before the fix,
0.245 s after, and 0.257 s before 0.11.1's change. The 1.0.0-rc1 trials are in
[superseded.json](performance/2026-12-11/superseded.json).

### Method

- **Startup:** ten launches after one discarded warm-up launch, timed from immediately before
  `CreateProcess` until the process has a visible, non-cloaked top-level window larger than
  100 × 100 pixels. The same disposable data folder is reused across the launches so caches can
  warm. Komando and Tabby request a 1280 × 800 window and open no Session; Windows Terminal
  always opens a tab, here a Command Prompt, in a window sized for the 107 × 40 grid. This
  measures a warm launch to a visible window, not a cold boot or readiness to type.
- **SSH setup:** Komando and Tabby use their built-in SSH clients. Windows Terminal runs
  `ssh.exe` in each tab through ConPTY, with a disposable `ssh_config` (`-F`) that loads no user
  configuration, agent or keys. The server is an AsyncSSH 2.24.1 fake shell on `127.0.0.1`. It
  generates a new Host Key per trial and accepts connections without user authentication. There
  is no local shell, real remote host or network delay. Ten Sessions are ten separate SSH
  connections, with Tabby's connection reuse disabled. Saved user profiles, credentials and
  settings are neither loaded nor changed: Windows Terminal runs from its portable folder, whose
  `settings` folder the script rewrites for each trial. Komando's SSH trials use the
  `benchmark_client` example, which seeds a disposable Project and unlocks a disposable Vault,
  then runs the unchanged library from the same build.
- **Terminal settings:** Cascadia Mono at 14 px (10.5 pt in Windows Terminal) and 100,000 lines
  of Scrollback in all three. The server checks that every terminal reports **107 columns ×
  40 rows**, the grid Komando's default 1280 × 800 window gives next to its sidebar. Tabby's
  window is sized to give that grid: 892 × 748 on 2026-11-27, 896 × 748 for the throughput runs
  on 2026-12-11. Its layout is at the edge of a column there: on 2026-12-11, 892 pixels gave 106
  or 107 columns and 900 gave 107 or 108. Windows Terminal is given the grid with `initialCols` and
  `initialRows`. Other settings keep each application's defaults. Update checks and Tabby's
  analytics are off.
- **Memory:** private resident working set (`psutil` USS), summed over the client's whole process
  tree: for Windows Terminal, `WindowsTerminal.exe` plus each tab's `OpenConsole.exe` and
  `ssh.exe`. Three fresh launches for each application and Session count; ten seconds after
  every shell is open, five samples one second apart. The figure is the median of the three
  launch medians. Sessions are idle with just the fixture prompt, not full Scrollbacks. MB means
  **1,000,000 bytes**. Shared pages, GPU memory and the server are excluded.
- **Throughput:** ten consecutive runs in one visible SSH Session, with a three-second pause
  before each. Each prints the same **1,000,000 colored log lines, 100,778,552 bytes**,
  pre-rendered in blocks of 600 lines outside the timer. The server writes each block, waits for
  SSH flow control, then sends `CSI 6 n`; timing stops when the cursor-position reply arrives,
  which the terminal sends after reading the last line. In Windows Terminal the reply comes back
  through ConPTY. The time includes SSH transport, output handling and parsing under GUI load,
  but not the GPU presenting the final frame. It is not a claim about Internet links, real
  shells or other workloads.
- **Order:** on 2026-12-11, MobaXterm's startups, throughput runs and idle launches in the
  morning. After the throughput fix: Komando's startups, then throughput runs for Komando,
  Windows Terminal, Tabby and MobaXterm, then Komando's idle launches, with only one benchmark
  application open at a time and no other program busy. The 2026-11-27 trials ran in the same
  order.

### MobaXterm

The method above applies, with these differences:

- **Settings:** each trial passes a disposable `MobaXterm.ini` with `-i`. MobaXterm's home and `/`
  folders are put next to it, so the user's own MobaXterm settings, sessions and passwords are
  neither read nor changed. Each Session is a saved SSH session with the fields of MobaXterm's
  default new SSH session, the fixture's address and Cascadia Mono. The trial's Host Key is
  written to its `[SSH_Hostkeys]`. A second `MobaXterm.exe -bookmark "Benchmark i"` hands each
  further Session to the running instance, so ten Sessions are ten tabs in one window. MobaXterm
  records the last `-i` path in `HKCU\Software\Mobatek\MobaXterm\LastIniPath`.
- **Font and grid:** MobaXterm takes whole font points only (10.5 is read as 10). At 10 pt its
  narrowest window with the session sidebar shown is 108 columns, so it uses **11 pt** (14.7 px
  against the others' 14 px). Its window is 1253 × 1008 with a 240-pixel sidebar for the
  107 × 40 grid; it was 1280 × 800 for the startup launches. On 2026-11-28 the ini asked for a
  300-pixel sidebar, which MobaXterm drew narrower while a 125 % display was primary; with only
  the 100 % display connected, 240 gives the same window and grid.
- **Scrollback:** MobaXterm keeps its default of **360,000 lines**. It stores this in an
  undocumented "advanced terminal settings" string, which the script does not write. The idle
  Sessions hold only the prompt, so this affects the throughput runs, not idle memory.
- **Defaults kept:** MobaXterm starts its X server, and for the active SSH tab it opens remote
  monitoring and its SSH browser over three more channels that run commands such as `ps -ef`,
  in `MobaSCP.exe` and `MobaSCPRi.exe`. All of this is in its memory figures. The fixture keeps
  these channels open without output and does not count them as Sessions. The monitoring bar
  (two rows) shows under the active tab only, so with ten Sessions the nine background tabs
  report 107 × 42 and the active tab 107 × 40.
- **Startup:** timed until MobaXterm's main window (`TMobaXtermForm`) appears, not its splash
  form. The discarded first launch includes unpacking its `/` folder.

### Trials not used

[superseded.json](performance/2026-12-11/superseded.json) keeps the 2026-12-11 trials that are not
in the results above:

- Komando 1.0.0-rc1 before the throughput fix (`6a8dca3`): 140 ms to a visible window, 22.2 and
  30.9 MB with 1 and 10 Sessions, and 0.487 s for the million log lines, plus a second throughput
  trial at 0.454–0.866 s (median 0.621 s).
- The morning's throughput trials for Windows Terminal (median 1.716 s, and a check at 1.810 s),
  Tabby (3.687 s) and MobaXterm (42.98 s), taken while a game client was also running.
- One MobaXterm idle launch with one Session, taken out of order while checking its grid:
  70.2 MB.
- Throughput trials that stopped before their first run because the grid was wrong: MobaXterm
  with a 300-pixel sidebar (100 × 40), and Tabby in an 892-pixel (106 × 40) and a 900-pixel
  window (108 × 40); and two one-run checks of Tabby's grid.

### Reproduce

From the repository root, on Windows with Tabby installed in `C:\Program Files\Tabby` and
MobaXterm in `C:\Program Files (x86)\Mobatek\MobaXterm` (close any running MobaXterm first):

```powershell
python -m venv target/tabby-benchmark/venv
& target/tabby-benchmark/venv/Scripts/python.exe -m pip install asyncssh==2.24.1 psutil==7.2.2 PyYAML==6.0.3
cargo build --release --locked --bin komando --example benchmark_client
gh release download v1.25.3131.0 -R microsoft/terminal -p 'Microsoft.WindowsTerminal_1.25.3131.0_x64.zip' -D target/bench-downloads/wt
Expand-Archive target/bench-downloads/wt/Microsoft.WindowsTerminal_1.25.3131.0_x64.zip target/wt-portable
```

Then run [compare.py](performance/2026-12-11/compare.py) with one application at a time, and
summarize:

```powershell
$benchmarkPython = 'target/tabby-benchmark/venv/Scripts/python.exe'
$benchmarkScript = 'docs/performance/2026-12-11/compare.py'
foreach ($benchmarkApp in @('komando', 'mobaxterm')) {
    & $benchmarkPython -B $benchmarkScript --app $benchmarkApp --mode startup --runs 10
}
foreach ($benchmarkApp in @('komando', 'wt', 'tabby', 'mobaxterm')) {
    & $benchmarkPython -B $benchmarkScript --app $benchmarkApp --mode throughput --runs 10
}
foreach ($benchmarkRepeat in 1..3) {
    foreach ($benchmarkSessions in @(1, 10)) {
        foreach ($benchmarkApp in @('komando', 'mobaxterm')) {
            & $benchmarkPython -B $benchmarkScript --app $benchmarkApp --mode idle --sessions $benchmarkSessions
        }
    }
}
& $benchmarkPython -B docs/performance/2026-12-11/summarize.py target/benchmark-2026-12-11
```

To measure Windows Terminal's and Tabby's startup and memory as well, run those modes for `wt`
and `tabby` too and change `reused` in summarize.py to return `False`. Output and disposable
configurations go under the ignored `target/benchmark-2026-12-11` directory. The summary takes
the newest complete trials it finds there, so move earlier trials out first. The script stops
only the processes it started. If font metrics, display scaling or Komando's layout differ, a
run stops and reports the grid it found: set `GRID` in compare.py to Komando's grid and adjust
`TABBY_WINDOW`, `MOBAXTERM_WINDOW` and `MOBAXTERM_SIDEBAR` until Tabby and MobaXterm report the
same grid.
[summarize.py](performance/2026-12-11/summarize.py) writes `results.json` and the README's light
and dark charts, `assets/benchmark-light.svg` and `assets/benchmark-dark.svg`; with
`--charts-only` it redraws them from the checked-in results. When repeating the run elsewhere,
record the machine and binary versions in `environment.json`.

## Earlier comparison: Komando 0.9.2

Measured on 2026-11-27, MobaXterm on 2026-11-28, with the method above, the 892 × 748 Tabby
window and MobaXterm's 300-pixel sidebar. Startup was measured at the `v0.9.2` tag (`3389102`);
memory and throughput at `79e2b82`, the commit before 0.9.2's startup change, which doesn't touch
the SSH or terminal code. On 2026-11-28 a second, 3840 × 2160 display at 125 % scale was also
connected and was the primary display. About half of MobaXterm's memory was its X server,
50 MB of the 95.9 MB with one Session.

| Metric | Komando 0.9.2 | Windows Terminal + OpenSSH | Tabby | MobaXterm |
|---|---:|---:|---:|---:|
| Warm launch to visible window, median of 10 | 154 ms | 233 ms | 705 ms | 676 ms |
| Memory, 1 idle SSH Session | 29.7 MB | 31.5 MB | 319.7 MB | 95.9 MB |
| Memory, 10 idle SSH Sessions | 36.5 MB | 131.6 MB | 383.8 MB | 139.7 MB |
| 1,000,000 colored log lines, median of 10 | 0.317 s | 1.410 s | 3.669 s | 41.01 s |

The [raw trials](performance/2026-11-27/results.json),
[environment](performance/2026-11-27/environment.json),
[trials not used](performance/2026-11-27/superseded.json) and
[scripts](performance/2026-11-27/compare.py) for that run are kept unchanged. Komando's startup
before 0.9.2, measured at `79e2b82`, was 209 ms (201–293 ms). The trials not used include a first
pass on the v0.9.1 release: 202 ms to a visible window, 30.9 and 36.8 MB with 1 and 10
Sessions, and 0.402 s for the million log lines.

## Slow and distant connections: Komando 0.4.0

Measured for Komando 0.4.0 with the throughput tests in `tests/throughput.rs`, which run an SSH
server and simulated links on the same machine. Each simulated link limits a single connection.
[Developing on Linux](development.md#developing-on-linux) describes the tests and how to run them.
"Before" is Komando 0.3.7, the version before these changes.

| Measurement | Link | Before | 0.4.0 |
|---|---|---:|---:|
| Prompt back after Ctrl+C during a flood of output | 10 Mbit/s, 30 ms | almost 4 s | **0.1 s** |
| Prompt back after Ctrl+C during a flood of output | 100 Mbit/s, 50 ms | almost 0.5 s | **0.1 s** |
| Extra delay on each key while a file uploads | 10 Mbit/s, 30 ms | over 0.5 s | **25 ms** |
| Extra delay on each key while a file uploads | 100 Mbit/s, 50 ms | 65 ms | **15 ms** |
| 1,000,000 log lines through one jump host | 25 ms to the jump host, 25 ms more to the host | 2.5 s | **1.5 s** |
| 1,000,000 log lines through two jump hosts | 25 ms per hop | 3.7 s | **2.0 s** |

## Earlier Tabby comparison: Komando 0.8.4

Measured on 2026-11-18 with the method above, except: five startup launches and five throughput
runs, Komando's installed 0.8.4 release for startup, and a **104 × 40** grid (Tabby window
867 × 748), the grid Komando 0.8.4's default window gave. Windows Terminal was not measured
again then; the README showed its 2026-11-13 figures from the last section below.

| Metric | Komando 0.8.4 | Tabby 1.0.238 |
|---|---:|---:|
| Warm launch to visible window, median | 203 ms | 687 ms |
| Private working set, 1 idle SSH Session | 29.7 MB | 319.6 MB |
| Private working set, 10 idle SSH Sessions | 36.5 MB | 380.8 MB |
| 1,000,000 colored log lines, median | 0.367 s | 3.729 s |

The [raw trials](performance/2026-11-18/results.json),
[environment](performance/2026-11-18/environment.json) and
[scripts](performance/2026-11-18/compare.py) for that run are kept unchanged.

## Earlier Tabby comparison: Komando 0.4.0

Measured on 2026-11-14 with the same method, except that Komando 0.4.0's default window gave a
**107 × 40** grid and Tabby's window was 892 × 748 to match it. Because the grids differ, these
figures are not directly comparable with the 0.8.4 run above.

| Metric | Komando 0.4.0 | Tabby 1.0.238 |
|---|---:|---:|
| Warm launch to visible window, median | 187 ms | 725 ms |
| Private working set, 1 idle SSH Session | 23.5 MB | 318.7 MB |
| Private working set, 10 idle SSH Sessions | 28.3 MB | 382.8 MB |
| 1,000,000 colored log lines, median | 0.808 s | 4.189 s |

The [raw trials](performance/2026-11-14/results.json),
[environment](performance/2026-11-14/environment.json) and
[scripts](performance/2026-11-14/compare.py) for that run are kept unchanged.

## Earlier Windows Terminal comparison: Komando 0.3.6

Measured on 2026-11-13 with the released **Komando 0.3.6** portable EXE, against
**Windows Terminal** running the **OpenSSH client that ships with Windows** (`ssh.exe`), the
usual way to reach a Linux server from Windows 11 without extra tools.

### Machine

| | |
|---|---|
| OS | Windows 11 Pro, build 26300 |
| CPU | AMD Ryzen 7 9800X3D (8 cores) |
| GPU | NVIDIA GeForce RTX 5070 Ti |
| RAM | 32 GB |
| Display | 2560 × 1440 at 100 % scale |

Both terminals connected to the same SSH server on `127.0.0.1`, with the same key. The window was
about 1600 × 1000 pixels in both.

### Results

#### Startup

Time from starting the process until its window is on screen, five launches for Komando (with an
empty data folder and with a library of projects and hosts, the same either way) and three for
Windows Terminal.

| | Median | Range |
|---|---:|---:|
| Komando | **235 ms** | 224–242 ms |
| Windows Terminal | 351 ms | 350–358 ms |

Komando's window is on screen **1.5× sooner**.

#### Memory

Private working set: the "Memory" column in Task Manager, summed over every process involved.
Komando is a single process. Windows Terminal runs `WindowsTerminal.exe`, plus one
`OpenConsole.exe` and one `ssh.exe` per tab.

| | Komando | Windows Terminal + OpenSSH |
|---|---:|---:|
| Open, no sessions | **21 MB** | — |
| 1 SSH session | **22 MB** | 29 MB (3 processes) |
| 10 SSH sessions | **29 MB** (1 process) | 127 MB (21 processes) |

With ten sessions Komando uses **4.3× less memory**. Each extra session costs Komando well under
1 MB. CPU use with ten idle sessions was 0 % for both.

Memory grows with scrollback. Komando keeps 100,000 lines per session by default (Windows Terminal
keeps 9,001), so after a session has printed millions of lines Komando holds far more history,
and more memory, than Windows Terminal does. With a 1600-pixel-wide window, a full 100,000-line
scrollback took about 380 MB. Lower it in Settings → Terminal if you don't need that much history.

#### Download size

| | Size |
|---|---:|
| Installer (`Komando-0.3.6-x64.msi`) | 13.3 MB |
| Portable (`Komando-0.3.6-x64.exe`) | 41.7 MB |

Everything is in that one file: the SSH and SFTP client, the fonts and the icons.

#### Throughput: where Windows Terminal is ahead

The server printed 1,000,000 colored log lines (95.6 MB) as fast as the terminal would take them,
three runs each:

| | Median | MB/s |
|---|---:|---:|
| Komando | 2.9 s | ~33 |
| Windows Terminal + OpenSSH | **1.4 s** | ~67 |

Windows Terminal finishes a flood like this about twice as fast. Komando is still well beyond what a
real log tail produces, and the window stays responsive while it streams, but on raw throughput it
is not ahead yet.

### Reproducing

The server was a small Python [asyncssh](https://asyncssh.readthedocs.io/) server with an
interactive fake shell. A `loggen <lines>` command wrote the log lines in blocks, waiting for the SSH
flow control after each one, and recorded how long the whole output took. Memory was read from the
`Win32_PerfFormattedData_PerfProc_Process` counters (`WorkingSetPrivate`), a few seconds after
the sessions had settled. Startup was timed from `CreateProcess` until a visible top-level window
belonging to the process appeared.
