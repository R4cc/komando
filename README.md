# Komando

Komando is a desktop app for working on servers. SSH terminals, file transfers, serial
consoles and remote desktops all open as tabs in one window, and your servers are sorted into
color-coded projects, so a production shell never looks like a staging one. It's a single native
program written in Rust that needs no OpenSSH, PuTTY, WSL or X server, and its window is up
about 150 ms after you launch it.
With ten SSH sessions open it uses about a quarter of MobaXterm's memory and a tenth of Tabby's.

- **Fast.** The window is up 154 ms after a warm launch. A million colored log lines print in
  0.32 s; Windows Terminal with OpenSSH takes 1.41 s and MobaXterm 41 s.
- **Light.** 36.5 MB of memory with ten idle SSH sessions, against 132 MB for Windows Terminal
  with OpenSSH, 140 MB for MobaXterm and 384 MB for Tabby.
- **Protocols.** SSH, SFTP, FTP and FTPS, Telnet, serial, RDP and VNC, with jump hosts and port
  forwarding.
- **Projects.** Each has its own color and icon, and a default user, key, jump hosts and startup
  commands that its hosts inherit.
- **Encrypted vault.** Passwords and keys are stored with Argon2id and XChaCha20-Poly1305 under
  your master password. `ssh-agent`, Pageant, 1Password, Bitwarden, KeePassXC, Secretive and
  YubiKeys work too.
- **Log reading.** Errors turn red and warnings orange, a minimap shows the whole scrollback,
  and search takes regular expressions.
- **Imports** hosts from `~/.ssh/config`, Tabby and MobaXterm.
- **Windows, Linux and macOS.** Free for noncommercial use.

<img src="assets/screenshot-dark.png" alt="Komando in dark mode with a discovered USB serial port and color-coded projects in the sidebar, highlighted SSH logs, and a scrollback minimap">

**Contents:** [Install](#install) · [Getting started](#getting-started) ·
[Features](#features) · [Performance](#performance) · [FAQ](#faq) · [Help](#help-and-feedback) ·
[License](#license)

---

## Install

Open the [latest release](https://github.com/R4cc/komando/releases/latest) and download one
file from **Assets**:

| System | File | Then |
|---|---|---|
| **Windows** | `Komando-<version>-x64.msi` | Run it. No admin rights needed, and later versions install from inside the app. |
| **Windows**, portable | `Komando-<version>-x64.exe` | Run it. Nothing gets installed. |
| **Linux** x86_64 | `Komando-<version>-linux-x86_64.tar.gz` | Unpack it and run `./install.sh`. |
| **macOS 12+**, Apple Silicon | `Komando-<version>-macos-arm64.dmg` | Drag Komando to Applications. |

> **Komando isn't code-signed yet**, so Windows SmartScreen and macOS warn on first launch. The
> [install guide](docs/install.md) shows how to get past that, how to verify a download's
> signature, what Linux needs (glibc 2.35 or later) and how to uninstall.

## Getting started

1. **Start Komando.** The welcome tour sets your theme and a master password for the vault. You
   can skip any step. To bring your hosts over from OpenSSH, Tabby or MobaXterm, use the tour's
   import step or **Settings → Import**.
2. **Click Add host.** Enter a name and the server's address, then click **Add host**. Your first
   host goes into a new project.
3. **Click the host to connect.** Komando asks for your user name and password. The first time,
   compare the server's fingerprint with one you trust before you accept it. Tick
   **Remember for this host** to keep the password in the vault.

To sign in with a key or an SSH agent instead, open the host's **Sign-in** tab. For a remote
desktop, right-click the host and choose **Set up RDP…** or **Set up VNC…**
([guide](docs/remote-desktop.md)).

After that, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> finds any host from a few letters of
its name. Your hosts and vault are kept in
[a folder on your computer](docs/install.md#where-your-data-lives).

---

## Features

### Projects and hosts

- **Shared defaults.** Set the user, credential, jump hosts and startup commands once for a
  project. Hosts use them unless they set their own.
- **Jump hosts and forwarding.** Reach servers behind a bastion. Local, remote and SOCKS forwards
  open with the session.
- **Startup commands** such as `cd /srv/app`, `sudo -i` or `tmux attach` run once the shell is
  ready.
- **Tabs per host.** A host's terminal, files, Telnet, FTP and remote desktops sit side by side
  in the title bar, one click apart.
- **Sharing.** Export a project as a `.komando` file for a teammate. Passwords and keys from your
  vault stay out of it.

### Files

<img src="assets/screenshot-sftp.png" alt="Komando's dark-mode Files tab with deployment folders, sizes, dates and permissions, alongside the sidebar and its discovered USB serial port">

- **SFTP in its own tab** next to the host's terminal. It also works on servers that allow SFTP
  only.
- **Drag and drop** files and whole folders from your file manager to upload them.
- **Favorite folders** like `/var/log`, for every server or just one.
- **FTP and FTPS** in the same browser, for NAS boxes and web hosting. TLS is required unless you
  switch it off.

### Logs

- **Highlighting.** ERROR in red, WARN in orange, `Active: active` in green. Built-in rules cover
  Linux and service logs; [add your own](docs/highlights.md) or import Tabby's.
- **Minimap and command rail.** The whole scrollback in miniature, with errors marked, and a mark
  beside each command you ran. Click either to jump there.
- **Search** with text or regular expressions across all of the output.

### Serial and Telnet

- **Plug in a console cable** and its port shows up in the sidebar. Komando remembers each
  cable's settings, even when Windows gives it a different COM number.
- **PuTTY's serial options**, plus **Send break** and a speed switch in the port's right-click
  menu. Saved ports reconnect when you plug the cable back in.
- **Telnet** for devices without SSH, as a tab of the host.

### Remote desktops

- **RDP and VNC** as tabs of their host, directly or tunneled through SSH.
- **Clipboard** shared for plain text in both directions.
- **RDP certificates** are checked before any credentials are sent.

See [what's supported](docs/remote-desktop.md#whats-supported).

### Security

- **Vault** encrypted with Argon2id and XChaCha20-Poly1305. It locks itself after a time you
  choose, and your sessions stay connected.
- **Host keys checked.** New servers ask for your trust, changed keys are blocked, and your
  OpenSSH `known_hosts` is honored.
- **Keys and agents.** OpenSSH and PuTTY `.ppk` keys, `ssh-agent`, Pageant, 1Password, Bitwarden,
  KeePassXC, Secretive and YubiKeys.
- **Sudo without retyping.** After a password sign-in, press Enter at the `sudo` prompt and
  Komando types the password for you.

**[All features](docs/features.md)** · [Keyboard shortcuts](docs/keyboard.md)

---

## Performance

<p align="center">
  <img src="assets/benchmark-dark.svg#gh-dark-mode-only" width="860" alt="Bar charts comparing Komando with Windows Terminal, Tabby and MobaXterm on launch time, memory and log throughput. The numbers are in the table below.">
  <img src="assets/benchmark-light.svg#gh-light-mode-only" width="860" alt="Bar charts comparing Komando with Windows Terminal, Tabby and MobaXterm on launch time, memory and log throughput. The numbers are in the table below.">
</p>

| Median, lower is better | Komando | Windows Terminal + OpenSSH | Tabby | MobaXterm |
|---|---:|---:|---:|---:|
| Window on screen after a warm launch | **154 ms** | 233 ms | 705 ms | 676 ms |
| Memory, 1 idle SSH session | **29.7 MB** | 31.5 MB | 320 MB | 95.9 MB |
| Memory, 10 idle SSH sessions | **36.5 MB** | 132 MB | 384 MB | 140 MB |
| 1,000,000 colored log lines | **0.32 s** | 1.41 s | 3.67 s | 41.0 s |

Measured with Komando 0.9.2 on 27 and 28 November 2026, on one Windows 11 PC against a local test
server. MobaXterm kept some of its own defaults, such as its X server, a larger font and a longer
scrollback. [How these were measured](docs/benchmarks.md) lists every setting and has results
for slow and distant connections too.

## FAQ

<details>
<summary><b>Does it need WSL, OpenSSH or PuTTY?</b></summary>
<br>

No. SSH is built into Komando. It reads OpenSSH and PuTTY keys, Tabby profiles and highlight
rules, and MobaXterm sessions, so you can bring your setup along.

</details>

<details>
<summary><b>Where are my passwords and keys kept?</b></summary>
<br>

In the encrypted vault on your computer, behind your master password. A password is only sent to
the server you sign in to, or typed for `sudo` when you press Enter at its prompt. Private keys
never leave your computer: Komando signs with them locally, or your SSH agent does.

A forgotten master password can't be recovered. Your projects and hosts are stored separately and
survive it.

</details>

<details>
<summary><b>Does Komando send anything over the internet?</b></summary>
<br>

Besides your own connections, two things, and you can switch off both:

- **Update checks**, on by default. Komando asks GitHub for the latest release a few seconds after
  it starts. Nothing is installed without asking. Switch it off in **Settings → About**.
- **Usage statistics**, off until you agree. Komando asks once, after the welcome tour. If you
  agree, release builds send one anonymous event a day to [Aptabase](https://aptabase.com) with
  the Komando version, the operating system's name, the time and a random ID that changes with
  every event. No hosts, addresses, commands or user names. Aptabase works out a rough location
  (country and region) from your IP address and doesn't keep the address. Builds without an
  Aptabase key, such as your own, never send anything. Switch it off in
  **Settings → Security & privacy**.

[Privacy](docs/privacy.md) has the details.

</details>

<details>
<summary><b>Which features are Windows-only?</b></summary>
<br>

SSH, SFTP, remote desktops, projects, the vault and themes work on all three systems. In-place
updates, the tray icon, notifications, WSL shells and a few more are Windows-only for now. See the
[full list](docs/features.md#windows-only-for-now).

</details>

## Help and feedback

- **Questions, bugs and ideas:** [open an issue](https://github.com/R4cc/komando/issues/new). For
  a bug, include your Komando version (Settings → About), your operating system and the steps
  that cause it.
- **What changed:** the [changelog](CHANGELOG.md) covers every release.
- **Contributing:** open an issue to talk about a change before you start on it.
  [docs/development.md](docs/development.md) explains how to build, test and release. Terms used
  in the code are in [GLOSSARY.md](GLOSSARY.md), and design decisions in [docs/adr](docs/adr).

## License

Komando's own code is under the [PolyForm Noncommercial License 1.0.0](LICENSE), so it's free
for noncommercial use. Third-party dependencies, and the vendored code, fonts and icons in
`vendor/` and `assets/`, keep their own licenses. Every download includes
`THIRD-PARTY-NOTICES.txt` with all of them.
