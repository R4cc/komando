<div align="center">

# Komando

**A fast SSH, SFTP, FTP, Telnet, RDP and VNC client that organizes your servers into projects.**<br>
One native app for terminals, files and remote desktops, built in Rust.

[![Latest release](https://img.shields.io/github/v/release/R4cc/komando?label=release&color=f97316)](https://github.com/R4cc/komando/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/R4cc/komando/total?color=f97316)](https://github.com/R4cc/komando/releases)
[![CI](https://github.com/R4cc/komando/actions/workflows/ci.yml/badge.svg)](https://github.com/R4cc/komando/actions/workflows/ci.yml)
![Windows · Linux · macOS](https://img.shields.io/badge/platforms-Windows%20%C2%B7%20Linux%20%C2%B7%20macOS-555)
[![License: PolyForm Noncommercial](https://img.shields.io/badge/license-PolyForm%20Noncommercial-555)](LICENSE)

**[Download](#download)** · [Quick start](#quick-start) · [Features](#features) · [Performance](#performance) · [Help](#help-and-feedback)

</div>

<br>

<img src="assets/screenshot-dark.png#gh-dark-mode-only" alt="Komando in dark mode: a sidebar of color-coded projects and hosts, an SSH session with highlighted logs, and a scrollback minimap on the right">
<img src="assets/screenshot-light.png#gh-light-mode-only" alt="Komando in light mode: a sidebar of color-coded projects and hosts, an SSH session with highlighted logs, and a scrollback minimap on the right">

## Why Komando

- **You always know where you're typing.** Servers live in projects, each with its own color
  and icon in the sidebar, so staging and production never look alike.
- **One app, not separate SSH, SFTP and remote desktop clients.** SSH, SFTP, FTP, Telnet, RDP and VNC, an encrypted vault, jump hosts, port
  forwarding and log highlighting, with no OpenSSH, WSL or X server needed.
- **Fast and light.** A single GPU-rendered process. In [our Windows benchmarks](#performance), its
  window appeared 154 ms after a warm launch, and ten idle SSH sessions used 36.5 MB, where the
  others used 132–384 MB.

## Download

**[⬇ Get the latest release](https://github.com/R4cc/komando/releases/latest)** and pick a file
under **Assets**:

| System | File |
|---|---|
| **Windows** (recommended) | `Komando-<version>-x64.msi`: installs without admin rights and updates from inside the app |
| **Windows**, portable | `Komando-<version>-x64.exe`: one file, nothing to install |
| **Linux** x86_64, X11 and Wayland | `Komando-<version>-linux-x86_64.tar.gz`: run `./install.sh` |
| **macOS 12+**, Apple Silicon | `Komando-<version>-macos-arm64.dmg`: drag to Applications |

SmartScreen or macOS warning on first launch? See the [install guide](docs/install.md), which
also covers Linux requirements, updates and uninstalling. Komando is free for noncommercial use
under the [PolyForm Noncommercial License](LICENSE).

## Quick start

1. **Take the welcome tour**, or skip it. It sets your theme and creates the master password for
   the encrypted vault. Coming from Tabby, MobaXterm or `~/.ssh/config`? Import your hosts from
   the tour or **Settings → Import**.
2. **Add an SSH host.** Click **Add host**, give it a name and the server's address, and
   click **Add host**. Komando puts your first host in a project for you. To pick a key, an SSH
   agent or a fixed user name, open the host's **Sign-in** tab.
3. **Click the host to connect.** Komando asks for your user name and password. The first time,
   check the server's fingerprint against one you trust before accepting it, and tick
   **Remember for this host** to save the password in the vault.

For a remote desktop, right-click the host and choose **Set up RDP…** or **Set up VNC…**
([guide](docs/remote-desktop.md)).

From then on, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> finds any host by typing a few
letters. Your hosts and vault stay in a [folder on your computer](docs/install.md#where-your-data-lives).

## Features

### Projects

- **Shared defaults.** Set the user, credential, jump hosts and startup commands once per
  project. Hosts inherit them unless you set their own.
- **Jump hosts and port forwarding.** Reach servers behind others, with local, remote and SOCKS
  forwards that open with the session.
- **Startup commands.** `cd /srv/app`, `sudo -i` or `tmux attach`, typed for you once the
  shell is ready.
- **Share a project** with a teammate as a `.komando` file. It leaves out the passwords and keys
  in your vault.

### Logs

- **Highlighting.** ERROR in red, WARN in orange, `Active: active` in green, with built-in rules
  for Linux and service logs. Add [your own](docs/highlights.md) or import Tabby's.
- **Minimap and command rail.** See the whole scrollback at a glance, with errors and warnings
  in color, and click a command's mark to scroll back to it.
- **Search** text or regular expressions across all of the output.

### Files over SFTP

<img src="assets/screenshot-sftp.png" alt="A host's Files tab, listing deployment folders with sizes, dates and permissions">

- **Files in a tab of their own**, one click from the host's terminal, also on servers that
  allow SFTP only.
- **Upload and download** files and folders, or drag them in from your file manager.
- **Favorite folders** like `/var/log`, on every server or just one.
- **FTP and FTPS** in the same browser, for NAS boxes and web hosting.

### Remote desktops

- **RDP and VNC** open as tabs of their host, directly or tunneled through SSH.
- **Shared clipboard** for plain text between your computer and the desktop.
- **RDP certificates are checked** before any credentials are sent.

See [what's supported](docs/remote-desktop.md#whats-supported) and how to set one up.

### Serial consoles

- **Plug in a console cable** and its port appears in the sidebar. One click opens it, with the
  settings that cable used last.
- **PuTTY's serial options**, plus **Send break** and the speed in the port's right-click menu.
  Save a port you use every day under a name, and it reconnects when you plug its cable back in.
- **Telnet** for devices without SSH, as a tab of the host.

### Security

- **Encrypted vault** for passwords and keys (Argon2id and XChaCha20-Poly1305), locked by your
  master password and locking itself after a time you choose.
- **Server fingerprints checked**, with your OpenSSH `known_hosts` honored.
- **SSH agents and PuTTY keys.** Sign in with `ssh-agent`, Pageant, 1Password, Bitwarden,
  KeePassXC, Secretive or a YubiKey, or with `.ppk` files.
- **Sudo without retyping.** After a password sign-in, when `sudo` asks for that password,
  press Enter and Komando types it for you.

**[All features](docs/features.md)** · [Keyboard shortcuts](docs/keyboard.md)

## Performance

<p align="center">
  <img src="assets/benchmark-dark.svg#gh-dark-mode-only" width="860" alt="Bar charts comparing Komando with Windows Terminal, Tabby and MobaXterm on launch time, memory and log throughput. The numbers are in the table below.">
  <img src="assets/benchmark-light.svg#gh-light-mode-only" width="860" alt="Bar charts comparing Komando with Windows Terminal, Tabby and MobaXterm on launch time, memory and log throughput. The numbers are in the table below.">
</p>

<p align="center"><sub>Komando 0.9.2, measured 2026-11-27 and 28 on one Windows 11 PC against a local test server.<br>Medians; lower is better. Each chart has its own scale.</sub></p>

| Median, lower is better | Komando | Windows Terminal + OpenSSH | Tabby | MobaXterm |
|---|---:|---:|---:|---:|
| Window on screen after a warm launch | **154 ms** | 233 ms | 705 ms | 676 ms |
| Memory, 1 idle SSH session | **29.7 MB** | 31.5 MB | 320 MB | 95.9 MB |
| Memory, 10 idle SSH sessions | **36.5 MB** | 132 MB | 384 MB | 140 MB |
| 1,000,000 colored log lines | **0.32 s** | 1.41 s | 3.67 s | 41.0 s |

MobaXterm kept some of its own defaults, such as its X server, a larger font and a longer
scrollback. [How these were measured](docs/benchmarks.md) explains every setting and has separate results for slow and
distant connections.

## FAQ

<details>
<summary><b>Does it need WSL, OpenSSH or PuTTY?</b></summary>
<br>

No. SSH runs inside Komando. It reads OpenSSH and PuTTY keys, Tabby profiles and highlight
rules, and MobaXterm sessions, so you can bring your setup with you.

</details>

<details>
<summary><b>Where are my passwords and keys kept?</b></summary>
<br>

In an encrypted vault on your computer, protected by your master password. A password is sent
only to the server you're signing in to, or typed for `sudo` when you press Enter at its prompt.
Private keys never leave your computer: Komando signs with them locally, or lets your SSH agent
do it.

A forgotten master password can't be recovered, but your projects and hosts are stored
separately and survive.

</details>

<details>
<summary><b>Does Komando send anything over the internet?</b></summary>
<br>

Apart from your own connections, two things you can switch off: the update check in
**Settings → About** and usage statistics in **Settings → Security & privacy**. See [Privacy](docs/privacy.md) for the details.

- **Update checks**, on by default. A few seconds after it starts, Komando asks GitHub for the
  latest release. Updates also download from GitHub, and nothing is installed without asking.
- **Usage statistics**, off unless you switch them on. Komando asks once, after the welcome
  tour. Switched on, official release builds send one anonymous event a day to
  [Aptabase](https://aptabase.com), so the developers can estimate how many people use Komando.
  It holds the Komando version, the operating system's name, the time and a random ID that
  changes with every ping: no hosts, addresses, commands or user names. Aptabase works out an
  approximate location (country and region) from your IP address and doesn't keep the address.
  Builds made without an Aptabase app key, such as your own, never send it.

</details>

<details>
<summary><b>Which features are Windows-only?</b></summary>
<br>

SSH, SFTP, remote desktops, projects, the vault and themes work on all three systems. In-place
updates, the tray icon, notifications, WSL shells and a few others are Windows-only for now; see
the [full list](docs/features.md#windows-only-for-now).

</details>

## Help and feedback

- **Questions, bugs and ideas:** [open an issue](https://github.com/R4cc/komando/issues/new).
  For a bug, include your Komando version (Settings → About), your operating system, and the
  steps that cause it.
- **What's new:** the [changelog](CHANGELOG.md) lists every release.
- **Want to change something?** Open an issue to discuss it first.
- **Building from source:** see [docs/development.md](docs/development.md) for build
  instructions, tests and the release process. Terms used in the code are in
  [GLOSSARY.md](GLOSSARY.md), and design decisions in [docs/adr](docs/adr).

## License

Komando's own code is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE).
Third-party dependencies keep their own licenses. Vendored code, fonts and icons do too, with
their license files next to them in `vendor/` and `assets/`. Every download includes
`THIRD-PARTY-NOTICES.txt` with all of them, and each release lists it among its files.
