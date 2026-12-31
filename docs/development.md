# Development

## Build it yourself on Windows

You need about 10 GB of free disk space. The first build takes 15 to 30 minutes. Later builds
take a minute or two.

1. Install the tools (PowerShell, once):

   ```powershell
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   winget install Rustlang.Rustup
   winget install Git.Git
   ```

   The Build Tools bring the Microsoft C++ compiler and the Windows SDK, which Rust needs.
   Open a **new** PowerShell window afterwards so the tools are on the PATH.

2. Get the code:

   ```powershell
   git clone https://github.com/R4cc/komando.git
   cd komando
   ```

3. Build:

   ```powershell
   cargo build --release
   ```

   The result is `target\release\komando.exe`, a single file with the C++ runtime, fonts and
   icons built in. Copy it wherever you like, for example `%LOCALAPPDATA%\Programs\Komando`.

4. To update later: `git pull`, then `cargo build --release` again.

Run the tests with `cargo test --lib`.

## Build it yourself on Linux or macOS

Install Rust with [rustup](https://rustup.rs), then:

- **Linux** (Debian/Ubuntu package names): `sudo apt install build-essential libxcb1-dev
  libxcb-xkb-dev libxkbcommon-dev libxkbcommon-x11-dev`. Build with
  `RUST_FONTCONFIG_DLOPEN=on cargo build --release`, as releases do, so fontconfig is loaded
  at startup instead of linked. Wayland and Vulkan are always loaded at startup, and the build
  supports both X11 and Wayland. The program links libxcb, libxkbcommon and libxkbcommon-x11, so
  it needs `libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0` at run time.
- **macOS**: install Xcode (GPUI compiles its Metal shaders with it; on Xcode 26 and later also
  run `xcodebuild -downloadComponent MetalToolchain`), then
  `MACOSX_DEPLOYMENT_TARGET=12.0 cargo build --release`, as releases do.

The program is `target/release/komando`. `packaging/build-linux.sh` and
`packaging/build-macos.sh` wrap it the way releases do. The first makes a tarball with
`install.sh`, for example `packaging/build-linux.sh 0.7.7 target/release/komando
Komando-0.7.7-linux-x86_64.tar.gz THIRD-PARTY-NOTICES.txt`. The second runs on macOS with the
same arguments and makes a `.dmg` holding `Komando.app`.

Every package carries `THIRD-PARTY-NOTICES.txt`: the licenses of the crates and of the fonts
and artwork built into Komando. `packaging/third-party-notices.sh THIRD-PARTY-NOTICES.txt`
writes it, with [cargo-about](https://github.com/EmbarkStudios/cargo-about) installed
(`cargo install cargo-about --locked`). When `assets/` gains third-party work, add its
license file to the list in that script. Any text file does for a package you only test.

## Versions and releases

The version is in `Cargo.toml` and every change is listed in [CHANGELOG.md](../CHANGELOG.md).
Follow the [versioning policy in AGENTS.md](../AGENTS.md#versioning).

Work lands on `develop`. `main` only changes through a pull request from `develop`, merged with
a merge commit, and releases are tagged on `main`. See the [branch policy in
AGENTS.md](../AGENTS.md#branches).

Publish a GitHub release with a tag that matches `Cargo.toml`, like `v0.2.0`. The
[release workflow](../.github/workflows/release.yml) checks the version once, then builds
Komando on Windows, Linux and macOS in parallel and attaches `Komando-0.2.0-x64.msi`,
`Komando-0.2.0-x64.exe`, `Komando-0.2.0-linux-x86_64.tar.gz`,
`Komando-0.2.0-macos-arm64.dmg` and `THIRD-PARTY-NOTICES.txt`, which the portable `.exe` has
no room for and every other download also holds. It also attaches a software bill of materials for
each platform (`Komando-0.2.0-windows-x64.cdx.json` and so on), which `packaging/sbom.sh` writes
with [cargo-cyclonedx](https://github.com/CycloneDX/cyclonedx-rust-cargo). Every download filename includes the release version; update the direct download buttons in [README.md](../README.md#install) and [docs/install.md](install.md) when bumping the version. Each platform's job can be rerun on its own. To rebuild an existing release, run the workflow
manually with its tag.

Once all four files are attached, sign them on your own computer:

```sh
packaging/sign-release.sh v0.2.0
```

It downloads the four files, signs them with the release key in one go (minisign asks for the
key's password once) and attaches a `<file>.minisig` for each. The updater installs the EXE or
MSI only with a valid signature for that exact file, so Windows copies aren't offered a release
until it is signed. Rebuilding a release replaces its files: sign it again afterwards. The script
needs [minisign](https://jedisct1.github.io/minisign/) and `gh`, and reads the secret key from
`$KOMANDO_RELEASE_KEY` (default `~/.minisign/komando-release.key`).

The secret key never goes to GitHub, not even as an Actions secret. Whoever controls the
repository or its workflows could use a secret stored there, and the signature is meant to
stop exactly them. Keep a backup of the key and its password offline. The public half,
[packaging/release-key.pub](../packaging/release-key.pub), is built into Komando, so a copy
only accepts updates signed with that key. A lost key can't be replaced through an update:
everyone would have to download the next version by hand. A new key pair is made with
`minisign -G -p packaging/release-key.pub -s ~/.minisign/komando-release.key`.

Publishing a release queues the Release workflow on `main`. That run checks that the tagged
commit is on `main` and verifies its Cargo version. The Windows build passes the executable
to a separate packaging job. Only the packaging job can request the Windows signing identity.

The first release with a new compiler or dependency set can still be slow. Shipping builds
use the release profile's optimization settings. CI uses `cargo build --profile ci`
and `cargo test --profile ci`: Komando is unoptimized, dependencies retain the dev profile's
optimizations, and assertions and overflow checks remain enabled. Local `cargo build` and
`cargo test --lib` keep their existing profiles. Besides the unit tests, CI runs the integration
suites that bring their own SSH server: `sign_in`, `forwards` and `latency`, and on Linux also
`agent`. The benchmark and compatibility suites (`throughput`, `compat`) and the native window
tests (`window_frame`, `theme_picker`) are ignored tests that CI leaves out. CI builds and
tests on Windows, Linux (where it also packs the tarball) and macOS. Branch pushes and pull
requests run CI; pushing a tag does not repeat those checks.

GitHub sometimes has no macOS runner free and drops the job after 15 minutes, which fails the
run. [retry-runner.yml](../.github/workflows/retry-runner.yml) starts such a job again, up to
three times. It leaves jobs that ran and failed alone, and doesn't cover release builds: start
those again with `gh run rerun <run> --failed`.

Both workflows upload Cargo's HTML timing reports as run artifacts for seven days. Download
`ci-build-timings` or `release-build-timings-<tag>` from the run's summary to see which crates
were rebuilt and how long compilation took. A cache hit saves dependency compilation; the
application and its final release LTO/link still need to build.

The installer is built from [packaging/komando.wxs](../packaging/komando.wxs) by
[packaging/build-msi.ps1](../packaging/build-msi.ps1) (WiX v5). CI builds it on every push, from
the CI program in `target\ci`, so a mistake in the installer shows up before a release. It asks whether to
install for the current user only (no administrator rights) or for all users; for scripted
installs, `msiexec /i Komando-0.2.0-x64.msi /qn` installs for the current user and adding `ALLUSERS=1`
installs for all users.

### Microsoft Store package

The Windows release job saves an unsigned x64 MSIX as the `store-submission-<tag>` workflow
artifact for seven days. Extract the artifact and upload the MSIX under **Komando Terminal →
Packages** in Partner Center. The Store signs it for distribution. Keep the unsigned package
out of the GitHub release downloads.

To build locally, install the Windows SDK, Git Bash and `cargo-about`. Run from the repository
root in PowerShell with Git Bash on PATH.

```powershell
cargo build --locked --release --bin komando
$v = (Get-Item target\release\komando.exe).VersionInfo.ProductVersion
bash packaging/third-party-notices.sh target/THIRD-PARTY-NOTICES.txt
./packaging/build-msix.ps1 -Version $v -BinDir target\release -Notices target\THIRD-PARTY-NOTICES.txt `
    -Out "target\msix\Komando-Terminal-$v-x64.msix"
```

[AppxManifest.xml](../packaging/AppxManifest.xml) uses the identity reserved in Partner Center.
The [Store package version](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-package-requirements)
must start above zero and end in zero. Minor zero is reserved for major release candidates,
so `1.0.0-rc3` becomes `1.0.3.0`. Stable versions add one to the minor field, so `1.0.0`
becomes `1.1.0.0`. The app still displays the Cargo version.

Windows package identity tells Komando to use Store updates and disable **Run as administrator**.
The manifest requests `runFullTrust` for the desktop executable, which runs as the signed-in user.

### Windows publisher signing

The Windows packaging job supports [Microsoft Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/how-to-signing-integrations).
It signs and timestamps `komando.exe` before WiX embeds it, then signs the completed MSI.
The portable download is a copy of that same EXE. The job checks both files for a valid
Authenticode signature, timestamp and expected publisher before uploading either one.
The offline Minisign step still covers the final downloads.

1. Create a **Public Trust** profile for the verified publisher. Grant the Azure application
   the **Artifact Signing Certificate Profile Signer** role scoped to that profile.
2. Restrict the `windows-release` GitHub environment to `main` and require review before signing.
   [Configure GitHub OIDC](https://github.com/Azure/artifact-signing-action/blob/v2.0.0/docs/OIDC.md)
   for that environment. Check the exact subject issued for this repository and environment
   when creating the federated credential. No certificate, client secret or Minisign key
   needs to be uploaded to GitHub.
3. Set these **repository Actions variables** together before publishing a release.

   | Variable | Value |
   |---|---|
   | `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID` | Identifiers for the Azure login |
   | `WINDOWS_SIGNING_ENDPOINT` | Regional HTTPS endpoint for the account |
   | `WINDOWS_SIGNING_ACCOUNT` | Artifact Signing account name |
   | `WINDOWS_SIGNING_PROFILE` | Public Trust certificate profile name |
   | `WINDOWS_SIGNING_PUBLISHER` | Full, exact `SignerCertificate.Subject` from a verified sample signed with this profile |

With all four `WINDOWS_SIGNING_*` variables absent, the job warns and produces files without
Authenticode signatures. Partial configuration or a signing or verification error stops Windows
publication. A publisher signature identifies the publisher. [SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)
can still warn about a new file.

## Icon artwork and local shells

The icon picker combines Lucide with the embedded Devicon catalog. Devicon SVGs retain their
colors and work offline; [the asset notice](../assets/devicon/README.md) records the pinned
upstream revision, license and update command. Command Prompt keeps its native artwork.

Local Shells have an optional saved icon override. Automatic selection recognizes PowerShell
and WSL distribution names from `-d`, `--distribution` or `--distribution=...`. Unknown custom
distributions use the generic Linux icon; users can select another in Settings → Local shells.
Registered WSL distributions are read from the current user's Lxss registration, without
starting Linux. Discovery is cached; Restore detected shells refreshes it and retains manual
icons. Docker/Rancher internal utility distributions are excluded.

## Advisories and vendored crates

The [Dependencies workflow](../.github/workflows/dependencies.yml) runs on every change to a
dependency and each Monday. `cargo deny` checks the crates from crates.io. It skips the patched ones
in `vendor/`, and Dependabot doesn't update those, so `tools/check-vendored-advisories.py` compares
their upstream version with RustSec's advisories and with those in the crate's own GitHub
repository, and lists newer releases:

```sh
git clone --depth 1 https://github.com/rustsec/advisory-db target/advisory-db
python3 tools/check-vendored-advisories.py target/advisory-db
```

When it fails, update the crate or backport the fix as its `KOMANDO.md` says. For a backport, or an
advisory about code Komando doesn't use, add an entry with the reason to
[vendor/advisories.toml](../vendor/advisories.toml).

## Remote desktop checks

`cargo test --lib desktop --locked` covers framebuffer rectangles and overlapping CopyRect,
input mapping and focus-loss releases, certificate pins, old-library compatibility and
credential references. Loopback RFB servers exercise no-auth and password sign-in, the
remember-password event, a raw framebuffer update and keyboard input through the real VNC
adapter. Silent TCP peers check cancellation during both protocols' handshakes.

These tests do not establish compatibility with real Windows RDP, xrdp or VNC servers.
Before extending protocol coverage, verify real sign-in, certificate rejection and change,
SSH routes with Jump Hosts, disconnect/reconnect, desktop resizing, mixed DPI, keyboard
layouts and focus loss during a drag. Use disposable host data and credentials. RDP currently
requires TLS or NLA/NTLM; VNC supports none or classic password authentication. Unsupported
security modes must fail explicitly rather than weaken a server's configuration.

## Developing on Linux

Komando ships for Windows, Linux and macOS (see [ADR 0014](adr/0014-linux-and-macos-builds.md)).
Linux is handy for tests and screenshots. You need the X11 libraries (`libxcb`, `libxkbcommon`,
`libxkbcommon-x11`). Set `RUST_FONTCONFIG_DLOPEN=on` if fontconfig has no pkg-config file.
`KOMANDO_HOME` replaces the data folder (`~/.config/Komando` on Linux), so a test can keep its
hosts and vault separate. `examples/demo.rs` seeds a throwaway data folder and opens a few
sessions; it's what produced the README screenshot.
Set `KOMANDO_DEMO_THEME=dark` for README captures. `KOMANDO_DEMO_DESKTOPS=1` configures RDP
and VNC on the demo's web01 so their menu entries open configured desktops, without opening one.
`KOMANDO_DEMO_SFTP=1` opens its file browser once SSH connects; use a loopback server that
offers SFTP for that capture (`logserver` supplies benchmark output only). Capture the real
demo window with isolated fixture data, and check the resulting PNG before replacing an asset.

### Output throughput

`throughput_sidebar_widen` times the terminal resize caused by collapsing the sidebar (100 to
134 columns), and the compaction that follows it off the UI thread:

```sh
cargo test --test throughput throughput_sidebar_widen -- --ignored --nocapture --test-threads=1
```

Getting wider stores no new cells: a row keeps the cells it had and reads blank past them until
something is written there (see `vendor/alacritty_terminal/KOMANDO.md`). So the resize only
reflows the text, with no allocation for every row, and nothing has to be prepared ahead.
Komando used to prepare row allocations off the UI thread for Scrollbacks of 4,096 rows or more;
that is gone. With 100,000 log rows in the dev/test profile on the Linux development host, the
blocking resize went from 198 ms synchronously (27 ms after the old preparation) to 17.6 ms.
These are headless resize measurements, not Windows sidebar click-to-paint measurements. The
benchmark also reports a 1,000-row case for comparison.

`throughput_sftp_divider_resize` exercises a sequence of widths matching an SFTP divider
drag with 56,000 log rows:

```sh
cargo test --test throughput throughput_sftp_divider_resize -- --ignored --nocapture --test-threads=1
```

Narrowing a row with an empty tail now truncates it without allocating a temporary vector.
The median step while narrowing from 177 to 169 columns was 7.65 ms in the baseline run;
the medians after the change were 3.79, 3.97 and 3.94 ms. Steps that wrap real text still
need to move cells and can be much slower: the largest observed step remained over 100 ms.
These headless tests time synchronous reflow, not GPUI rendering or Windows SFTP interaction.

Reflows are spaced by twice the previous reflow duration with a maximum interval of 100 ms,
measured from the previous reflow's start. Previously the interval was five times that duration,
with no cap: a 250 ms reflow could leave another second before the next requested width. A
regression test covers the cooldown. The current grid continues repainting while a new column
count waits; reflow itself is still synchronous.

`tests/throughput.rs` measures how fast SSH output gets into the terminal: an SSH server in
the test process prints 1,000,000 colored log lines through the real Session path, while a
stand-in for the UI copies the screen every frame, and then the same lines without their colors.
The server renders the lines before the clock starts: formatting them takes it longer than Komando
takes to show them. Encrypting them is still about as slow as all Komando does, so
`throughput_receiving_encrypted_output` has the server encrypt everything ahead and times only
Komando. Another test feeds the same output straight
into the parser, without SSH, and then the same lines without colors and with accented, Cyrillic and CJK messages. A third runs several busy Sessions at once while it types in a
quiet one, and reports how long the output took and how long each typed key took to show
(`KOMANDO_THROUGHPUT_SESSIONS`, default 8). A fourth types in a Session while a large file and
a folder of small files download, then upload, over SFTP on its connection, directly and through simulated
links with latency and limited bandwidth (`KOMANDO_THROUGHPUT_SFTP_MB` sets the direct file's
size, default 512). A fifth fills Scrollbacks of 100,000 and 500,000 lines and times what
holds the terminal locked: Copy output, resizes, and finding Command Marks. A sixth,
`throughput_scrollback_memory`, fills Scrollbacks of 100,000 and 500,000 lines at 177 and 350
columns with a mix of log lines, prompts, blank lines and long lines, and reports the memory they
take: live heap bytes (counted by an allocator that only counts during this test) and the
process's private bytes, per row and in total, how many cells hold anything, and what widening by
a column, halving the width and compacting the rows cost; then what trimming the rows' blank
tails gives back, as Komando does once output pauses, and what refilling the Scrollback takes. Each case runs in a process of its own
(`KOMANDO_THROUGHPUT_MEMORY=500000x350` runs one), since Windows' heap keeps freed memory for
about a second before giving it back. A seventh floods a shell with colored logs until Ctrl+C
arrives, directly and through the same simulated links, and reports how long the prompt took to show after Ctrl+C, how much output still arrived after
it, and how fast the flood ran; it compares the shell's paced SSH window (`src/session/pace.rs`)
with the fixed windows Komando used before (2 MiB, and 8 MiB). The simulated links queue
without limit, so how much output is still on its way when Ctrl+C is pressed is up to the SSH
window alone (`KOMANDO_THROUGHPUT_LINK` picks links by name). The
`throughput_through_jump_hosts_*` tests measure output through one and two Jump Hosts, next to the
same without one: the benchmark server also forwards `direct-tcpip` channels, so a chain of
them stands in for Jump Hosts, with simulated links (25 ms each way, 1 Gbit/s or 100 Mbit/s)
to the first hop or between every hop. `_log_lines` times the 1,000,000 log lines, `_typing`
types in one Session while four others print through the same Jump Host and then times how
long Ctrl+C takes to stop a Session that prints, and `_sftp` downloads a large file while it
types (`KOMANDO_THROUGHPUT_JUMPS` sets the most Jump Hosts, default 2). All of these servers
run on this machine, so its processors are shared and each simulated link limits a single
connection. They run on Windows too:

```sh
cargo test --release --test throughput -- --ignored --nocapture --test-threads=1
```

`KOMANDO_THROUGHPUT_LINES` and `KOMANDO_THROUGHPUT_RUNS` change the size and the number of runs.
`KOMANDO_THROUGHPUT_PORT` uses an SSH server already listening on that port instead.
`KOMANDO_PACE_DEBUG=1` prints each ping the shell's window pacing takes into account.

Komando builds against a patched russh in `vendor/russh` that lets a channel keep a receive
window of its own; `vendor/russh/KOMANDO.md` says what changed and how to carry it over to a
new russh release. It also builds against patched vte and alacritty_terminal in `vendor/vte` and
`vendor/alacritty_terminal`, which parse printable ASCII and write it to the grid in runs rather
than one character at a time, read simple CSI sequences such as color changes in one go, and keep
whole lines of a flood as bytes until something reads them (use `Grid::read_row` for code that
reads the whole Scrollback);
their `KOMANDO.md` files say what changed, how to run their tests and how to carry the changes
over to new releases.

gpui's Windows backend is patched in `vendor/gpui-pre-windows`. While the window is dragged it
isn't redrawn at every step. Each new size is presented as soon as an edge is resized, and a
hidden or minimized window isn't invalidated at every vblank. Its `KOMANDO.md` lists what to
check on Windows after changing it. Keep its version in step with `gpui-pre`, which
`Cargo.toml` pins with `=`.

`src/ui/terminal_view/render_bench.rs` times the terminal's per-frame work without a window: copying
the screen out of the terminal and laying out its rows with GPUI's real text system, for a
static screen, typing, a log flood, a TUI redrawing a few rows, Unicode-heavy screens and a
screen of thousands of distinct glyph clusters. It reports the median and p95 per frame and how
many clusters were shaped (`KOMANDO_RENDER_FRAMES` sets the frame count, default 400). It runs on
Linux only:

```sh
cargo test --release --lib render_bench_ -- --ignored --nocapture --test-threads=1
```

To include rendering, run the whole app against `examples/logserver.rs`. It writes a key pair
for `examples/demo.rs`, floods each shell it opens and prints how long the terminal took to take
in the output. It also logs the size each terminal opens at and each size the app sends, with
the time it arrived. `KOMANDO_DEMO_PORT` sets its port (default 2222) for both. `KOMANDO_DEMO_SCROLLBACK`
sets the demo's Scrollback length, and `KOMANDO_DEMO_MEM=1` makes the demo print every 5 seconds
its live heap, peak heap and, on Windows, private bytes and working set (elsewhere the resident
set). `KOMANDO_DEMO_STRESS=1,8,8` opens 8 Sessions:

```sh
cargo run --release --example logserver -- target/bench 1000000 3
KOMANDO_DEMO_DIR=target/bench/data KOMANDO_DEMO_KEY=target/bench/client_ed25519   KOMANDO_DEMO_HOST_KEY=target/bench/host_ed25519.pub KOMANDO_DEMO_STRESS=1,1,1   cargo run --release --example demo
```

### Terminal compatibility tests

`tests/compat.rs` runs real programs (vim, htop, tmux, less, bash, and an SSH session against
a throwaway local `sshd`) in a real pseudo-terminal with Komando's terminal settings, and drives
them with Komando's own key, mouse and wheel encoding. They need those programs installed, so
they are ignored by default:

```sh
cargo test --test compat -- --ignored --test-threads=1
```

A missing program is skipped with a note. Put programs unpacked elsewhere on
`KOMANDO_COMPAT_PATH` (for example a `.deb` extracted with `dpkg-deb -x`, along with
`LD_LIBRARY_PATH` for its libraries).

### SFTP stress test

`compat_sftp_stress` puts the SFTP transfers under load against the same throwaway `sshd`:
a large file each way, a folder of 1000 small files each way, deleting it, several transfers at
once, 1000 separate downloads started together, and canceling. It runs each three times:
directly, through a proxy that adds latency (25 ms each way), and through one that also limits
the speed (1 MiB/s), and prints the timings. Every transferred byte is checked.

```sh
TMPDIR=~/.cache/komando-stress cargo test --test compat compat_sftp_stress -- --ignored --nocapture
```

`KOMANDO_STRESS_MB` sets the large file's size (default 128), `KOMANDO_STRESS_LATENCY_MS` the
delay and `KOMANDO_STRESS_SLOW_KBPS` the slow link's speed in KiB/s (0 skips it). Point
`TMPDIR` at a disk: on a RAM-backed `/tmp` large files run the machine out of memory.

### Updates

Outside the Microsoft Store, Settings → About checks the latest GitHub release (`/repos/R4cc/komando/releases/latest`) and
installs it: a portable `komando.exe` in a writable folder is swapped in place (the old file is
kept as `komando.exe.old` until the next start), an MSI install runs the new installer. An install
for all users is the one under Program Files; one for a single user is in a writable folder too
(`%LOCALAPPDATA%\Programs\Komando`), and is recognized by the `installed-with-msi.txt` file the
MSI puts next to `komando.exe`. Downloads are checked against the size and SHA-256 digest GitHub
lists, and against their minisign signature (see [Versions and releases](#versions-and-releases)).

On Linux and macOS the check is the same, but the update button only opens the release page, and
nothing is installed. An update is offered only once that platform's own file
(`Komando-<version>-linux-x86_64.tar.gz` or `Komando-<version>-macos-arm64.dmg`) is attached, so a
release whose Linux build is still running isn't offered yet. Windows files never count for them.

To try the flow against the current release, start Komando with `KOMANDO_PRETEND_VERSION=0.0.1`
(on macOS from Terminal: `KOMANDO_PRETEND_VERSION=0.0.1 /Applications/Komando.app/Contents/MacOS/komando`).
On Linux and macOS the check uses a proxy only from `HTTPS_PROXY`/`ALL_PROXY` and trusts only
the bundled web roots; the system's proxy settings and certificate store are Windows-only.

### Profiling

Set `KOMANDO_PERF=1` and Komando prints, every 5 seconds, how often the hot paths ran and how
long they took (window renders, terminal grid, minimap, command rail, output wake-ups). Off by
default; each probe is then a single atomic load.

Set `KOMANDO_STARTUP_TRACE=1` and Komando prints each startup step with the time since the
process was created, so the time Windows spends loading the executable is included:

```
startup     13.6 ms  (+   4.4)  platform ready
startup     16.9 ms  (+   0.1)  app initialized
startup     18.4 ms  (+   1.5)  window created
startup     30.1 ms  (+  10.1)  window opened
startup    168.0 ms  (+ 137.8)  first frame drawn
startup    184.7 ms  (+  16.7)  highlights compiled
```

Release builds have no console. Read the same lines from the log file: redirecting stderr with
`Start-Process -RedirectStandardError` slows each line by about 30 ms, which distorts the trace.

On a fast PC the longest step is creating the Direct3D device, which loads the GPU driver
(~120 ms on an RTX 5070 Ti). gpui starts it on a thread of its own as soon as its platform is
created and collects the devices when the first window draws (`vendor/gpui-pre-windows/KOMANDO.md`).
Until then the main thread sets up DirectWrite, registers the bundled fonts, reads the settings,
Hosts and Highlight Rules (`Loaded::load`) and builds the first frame.

With several cores, work done while the driver loads is free. With one or two it isn't: all of it
adds up before the window shows. So put off what the first frame doesn't need, as compiling the
Highlight Rules is, rather than moving it to another thread. To see how startup feels on such a
PC, pin Komando to one or two CPUs (`SetProcessAffinityMask`), and compare CPU cycles
(`QueryProcessCycleTime`) as well as time; a Job object's CPU rate cap is enforced too coarsely to
slow a startup this short. Graphics drivers keep compiled shaders per executable, so a copy of
`komando.exe` under a new name shows the first start after an update.

For load tests the demo has a stress mode: `KOMANDO_DEMO_STRESS=30,10,24` creates 30 projects of
10 hosts and opens 24 sessions, all against the demo's test SSH server. Point the server's
`ForceCommand` at a script that streams logs (a `while` loop of `printf`s will do) to make every
session busy. Add `,idle` (`30,10,24,idle`) to show a quiet local shell while the rest stream in
the background; nothing should be redrawn then. Measure a `--release` build: debug builds are
several times slower in different places.

### Mixed load and performance comparisons

The mixed-load test creates a temporary library with 500 Projects and 10,000 Hosts, opens
32 real SSH connections to a throwaway local `sshd`, streams 320,000 Unicode log lines, and
runs 32 simultaneous downloads into one folder. It checks every downloaded byte, unique
filenames, bounded Scrollback, final output, and clean disconnection:

```sh
cargo test --release --test compat compat_many_projects_connections_and_downloads -- --ignored --nocapture
```

Three smaller workloads compare the former algorithm with the optimized production path
in the same process. They cover 40-row highlighted repaints in both Themes, 10/100/500
Projects, and 1,000 queued download reservations (32 active) with identical filenames:

```sh
cargo test --release --lib stress_ -- --ignored --nocapture --test-threads=1
```

These print timings without machine-dependent pass/fail thresholds. SSH tests run entirely against temporary
fixtures; they do not connect to saved Hosts or change a user's library.

## Design notes

- [GLOSSARY.md](../GLOSSARY.md): the terms used in code and docs (Project, Host, Session,
  Vault, …).
- [docs/adr](adr): decisions and why: Linux and macOS builds beside Windows, embedded SSH client,
  native GPU UI, master-password vault, a sidebar of hosts instead of tabs.
