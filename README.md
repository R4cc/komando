# Komando

Komando is an all-in-one SSH terminal, file transfer client, serial console and remote desktop client built with GPUI and Rust. Servers are sorted into color-coded projects so they are clearly distinguishable.

- Connects over SSH, SFTP, FTP and FTPS, Telnet, serial, RDP and VNC, with jump hosts and port
  forwarding.
- Projects can be customized via color and icon, set a default user, jump hosts and startup commands
  for their hosts.
- Passwords and keys are saved to an encrypted vault that's locked via a master password.
  Alternatively, sign in with an SSH agent or a password manager.
- Needs no account and no server. Host keys are checked, outdated encryption is off, and
  [companies](#for-companies) can manage it with policies.
- Custom highlighting rules, a minimap of the entire scrollback and a fast search make errors easy to
  find.
- Imports hosts from `~/.ssh/config`, Tabby and MobaXterm.
- Launches in about 140 ms and uses 31 MB of memory with ten open SSH sessions
  ([measurements](#performance)).
- Runs on Windows 11, Linux and macOS.

<img src="assets/screenshot-dark.png" alt="Komando in dark mode with a discovered USB serial port and color-coded projects in the sidebar, highlighted SSH logs, and a scrollback minimap">

**Contents:** [Install](#install) · [Getting started](#getting-started) ·
[Features](#features) · [For companies](#for-companies) · [Performance](#performance) · [FAQ](#faq) · [Help](#help-and-feedback) ·
[License](#license)

---

## Install

<p>
  <a href="https://apps.microsoft.com/detail/9PFR7GF2GZNC"><img src="assets/badge-microsoft-store.svg" height="56" alt="Download from the Microsoft Store"></a>
  &nbsp;
  <a href="https://github.com/R4cc/komando/releases/latest"><img src="assets/badge-github-releases.svg" height="56" alt="Download latest release from GitHub Releases"></a>
</p>

<p>
  <a href="https://github.com/R4cc/komando/releases/download/v1.0.0/Komando-1.0.0-x64.msi"><img src="assets/badge-windows.svg" height="48" alt="Download Komando for Windows (x64 MSI installer)"></a>
  &nbsp;
  <a href="https://github.com/R4cc/komando/releases/download/v1.0.0/Komando-1.0.0-macos-arm64.dmg"><img src="assets/badge-macos.svg" height="48" alt="Download Komando for macOS (Apple Silicon DMG)"></a>
  &nbsp;
  <a href="https://github.com/R4cc/komando/releases/download/v1.0.0/Komando-1.0.0-linux-x86_64.tar.gz"><img src="assets/badge-linux.svg" height="48" alt="Download Komando for Linux (x86_64 tar.gz)"></a>
</p>

On Windows 11, get [Komando Terminal from the Microsoft Store](https://apps.microsoft.com/detail/9PFR7GF2GZNC),
use the quick downloads above, or open the [latest release](https://github.com/R4cc/komando/releases/latest)
to pick any file under **Assets**:

| System | File | Then |
|---|---|---|
| Windows 11 | `Komando-<version>-x64.msi` | Recommended way of installing. |
| Windows 11, portable | `Komando-<version>-x64.exe` | Portable executable |
| Linux x86_64 | `Komando-<version>-linux-x86_64.tar.gz` | Unpack it and run `./install.sh`. |
| macOS 12+, Apple Silicon | `Komando-<version>-macos-arm64.dmg` | Drag Komando to Applications. |

> Windows SmartScreen and macOS may warn on first launch. The [install guide](docs/install.md)
> explains how to check the publisher and verify the release signature, what Linux needs
> (glibc 2.35 or later) and how to uninstall. Administrators can read
> [Komando on company computers](docs/deployment.md).

## Getting started

1. In the welcome tour, choose **Add host** or **Import hosts**. To work locally, choose
   **Skip tour** and open a shell from the sidebar.
2. To add a host, enter a name and the server's address, then click **Add host**.
3. Click the host to connect. Komando asks for the host's user name and password. Tick
   **Remember for this host** to save the password in the vault.

To sign in with a key or an SSH agent instead, open the host's **Sign-in** tab. For a remote
desktop, click **+** beside the host's tabs and choose **Set up RDP…** or **Set up VNC…**
([guide](docs/remote-desktop.md)).

After that, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> finds any host from a few letters of
its name. Hosts and vault are kept in
[a local folder](docs/install.md#where-your-data-lives).

---

## Features

### Projects and hosts

- Set the user, credential, jump hosts and startup commands once for a project. Hosts use them
  unless they set their own.
- Jump hosts reach servers behind a bastion. Local, remote and SOCKS forwards open with the session.
- Startup commands such as `cd /srv/app`, `sudo -i` or `tmux attach` run once the shell is
  connected.
- The title bar has a tab for each part of the connected host: terminal, files, Telnet, FTP and
  remote desktop.
- Export a project as a `.komando` file to share it with other Komando users. Passwords and keys
  are left out.

### Files

<img src="assets/screenshot-sftp.png" alt="Komando's dark-mode Files tab with deployment folders, sizes, dates and permissions, alongside the sidebar and its discovered USB serial port">

- Drag files and whole folders in from a file manager to upload them.
- Keep folders like `/var/log` as favorites to open them in one click.

### Logs

- Built-in highlighting rules cover Linux and service logs; [custom rules](docs/highlights.md) can be added.
- Search all of the output with text or regular expressions.

#### Minimap

The minimap is displayed at the right edge of the terminal and shows the whole scrollback at once, each
line in its highlight color. Errors show up red and warnings orange, so after a long log output it's clear where errors are located before reading a single line. Clicking a spot or
dragging the slider jumps there. Search matches are marked on it too.

<img src="assets/screenshot-minimap.png" width="560" alt="A journalctl log in Komando with a burst of red ERROR lines, and the minimap on the right showing the whole scrollback with the same burst marked in red under its slider">

The minimap was inspired by the same function in VS Code.

#### Command rail

Every entered command gets a mark on the rail at the left side of the terminal. Hovering a mark
shows the command and when it ran, and clicking it scrolls back to where it started. It also allows you to quickly jump to the top or bottom of the scrollback.

Main benefits this introduces are with long sessions, where a large file was printed to the terminal. The command rail helps you jump to a specific part of a previously executed command. The rail can be turned off in **Settings → Terminal**.

<img src="assets/screenshot-command-rail.png" width="640" alt="The command rail on the left edge of the terminal, with a mark for each command and a card showing the hovered command, free -m, with its prompt and time">

It was inspired by the same functionality that a lot of AI coding harnesses have to jump to previous prompts. 

### Serial and Telnet

- Plug in a console cable and its port shows up in the sidebar. Komando remembers each cable's
  settings, even when Windows gives it a different COM number.
- PuTTY's serial options, plus **Send break** and a speed switch in the port's right-click menu.
  Saved ports reconnect when the cable is plugged back in.
- Telnet for devices without SSH, as a tab of the host.

### Remote desktops

- RDP and VNC open as tabs of their host, directly or tunneled through SSH.
- Plain text copied on either side can be pasted on the other.
- RDP certificates are checked before any credentials are sent.

See [what's supported](docs/remote-desktop.md#whats-supported).

### Security

- The vault is encrypted with Argon2id and XChaCha20-Poly1305. It locks itself after a set time,
  and open sessions stay connected.
- New servers have to be trusted first, changed host keys are blocked, and the OpenSSH
  `known_hosts` file is honored.
- Signs in with OpenSSH and PuTTY `.ppk` keys, `ssh-agent`, Pageant, 1Password, Bitwarden,
  KeePassXC, Secretive or a YubiKey.
- Outdated SSH encryption (SHA-1, CBC) is only used for servers it was allowed for.
- After a password sign-in, pressing Enter at the `sudo` prompt makes Komando type the password.

[All features](docs/features.md) · [Keyboard shortcuts](docs/keyboard.md)

---

## For companies

- **License:** free for internal use in companies of any size, and for managing customers' servers
  ([license](#license)).
- **Rollout:** an MSI for silent installs, with updates that can be switched off and rolled out
  centrally.
- **Policies:** Group Policy on Windows, a file on Linux and macOS. They can switch off saved passwords,
  command history, Telnet, FTP, outdated SSH encryption and accepting changed host keys, and limit
  how long the vault stays unlocked.
- **Data:** hosts, settings and the vault stay on the computer. [Privacy](docs/privacy.md) lists every
  connection Komando makes on its own, and each can be switched off.
- **Supply chain:** releases are signed and carry a build attestation and, after 1.0.0-rc4, a software
  bill of materials. Dependencies are checked for known vulnerabilities every week.

Good to know before a rollout: the Windows files have no Authenticode signature yet, and the macOS app
isn't notarized. The [deployment guide](docs/deployment.md) covers this and everything above, and
[SECURITY.md](SECURITY.md) how vulnerabilities are handled.

---

## Performance

<p align="center">
  <img src="assets/benchmark-dark.svg#gh-dark-mode-only" width="860" alt="Bar charts comparing Komando with Windows Terminal, Tabby and MobaXterm on launch time, memory and log throughput. The numbers are in the table below.">
  <img src="assets/benchmark-light.svg#gh-light-mode-only" width="860" alt="Bar charts comparing Komando with Windows Terminal, Tabby and MobaXterm on launch time, memory and log throughput. The numbers are in the table below.">
</p>

| Median, lower is better | Komando | Windows Terminal + OpenSSH | Tabby | MobaXterm |
|---|---:|---:|---:|---:|
| Window on screen after a warm launch | **141 ms** | 233 ms | 705 ms | 390 ms |
| Memory, 1 idle SSH session | **23.0 MB** | 31.5 MB | 320 MB | 70.2 MB |
| Memory, 10 idle SSH sessions | **31.0 MB** | 132 MB | 384 MB | 112 MB |
| 1,000,000 colored log lines | **0.18 s** | 1.29 s | 3.63 s | 42.2 s |

Measured on one Windows 11 PC against a local test server. Komando's memory and log lines were
measured on 22 December 2026, after 1.0.0-rc4, and its launch on 11 December. The other
applications' log lines and all of MobaXterm's figures are from 11 December, and Windows Terminal's
and Tabby's launch and memory from 27 November.
MobaXterm kept some of its own defaults, such as its X server, a larger font and a longer
scrollback. [How these were measured](docs/benchmarks.md) lists every setting and has results
for slow and distant connections too.

## FAQ

<details>
<summary><b>Does it need WSL, OpenSSH or PuTTY?</b></summary>
<br>

No. SSH is built into Komando. It reads OpenSSH and PuTTY keys, Tabby profiles and highlight
rules, and MobaXterm sessions, so an existing setup comes along.

</details>

<details>
<summary><b>Where are my passwords and keys kept?</b></summary>
<br>

In the encrypted vault on the local computer, behind the master password. A password is only sent
to the server it signs in to, or typed for `sudo` when Enter is pressed at its prompt. Private keys
never leave the computer: Komando signs with them locally, or the SSH agent does.

A forgotten master password can't be recovered. Projects and hosts are stored separately and
survive it.

</details>

<details>
<summary><b>Does Komando send anything over the internet?</b></summary>
<br>

Besides the connections it's told to make, two things, and both can be switched off.

Update checks are on by default. Komando asks GitHub for the latest release a few seconds after
it starts, and installs nothing without asking. They can be switched off in **Settings → About**.

Usage statistics are off until agreed to. Komando asks once, after the welcome tour. Once
agreed, release builds send one anonymous event a day to [Aptabase](https://aptabase.com) with
the Komando version, the operating system's name, the time and a random ID that changes with
every event. No hosts, addresses, commands or user names. Aptabase works out a rough location
(country and region) from the IP address and doesn't keep the address. Builds without an
Aptabase key, such as self-built ones, never send anything. They can be switched off in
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

For questions, bugs and ideas, [open an issue](https://github.com/R4cc/komando/issues/new/choose). A bug
report should include the Komando version (Settings → About), the operating system and the steps
that cause it. The [changelog](CHANGELOG.md) covers every release.

[CONTRIBUTING.md](CONTRIBUTING.md) explains how to contribute a change, and
[docs/development.md](docs/development.md) how to build, test and release. Report vulnerabilities
[privately](SECURITY.md). Terms used in
the code are in [GLOSSARY.md](GLOSSARY.md), and design decisions in [docs/adr](docs/adr).

## License

Komando is free to use, at home and at work, including in for-profit companies of any size. You
can't sell it, or use its code in a product you sell.

Its own code is under your choice of two [licenses](LICENSE), whose terms are what counts:

- **PolyForm Noncommercial 1.0.0:** use, change and share it for noncommercial purposes.
- **PolyForm Internal Use 1.0.0:** use and change it for your company's internal business
  operations, without distributing it to others. An additional permission covers paid work for
  customers, such as managing their servers.

Third-party dependencies, and the vendored code, fonts and icons in
`vendor/` and `assets/`, keep their own licenses. Every download includes
`THIRD-PARTY-NOTICES.txt` with all of them.
