# Installing Komando

Get the latest release from the
[releases page](https://github.com/R4cc/komando/releases/latest) and pick a file under **Assets**:

| System | File | How |
|---|---|---|
| **Windows** (recommended) | `Komando-<version>-x64.msi` | Installs for you without admin rights, or for every user. Updates from inside the app after you confirm; an install for every user needs administrator approval. |
| **Windows**, portable | `Komando-<version>-x64.exe` | One file, nothing to install. |
| **Linux** x86_64, X11 and Wayland | `Komando-<version>-linux-x86_64.tar.gz` | Run `./install.sh`, or `./komando` from the folder. |
| **macOS 12+**, Apple Silicon | `Komando-<version>-macos-arm64.dmg` | Drag Komando to Applications. |

## Windows SmartScreen warns about the portable EXE

Komando isn't code-signed yet. Right-click the file → **Properties** → tick **Unblock** → **OK**,
or run this in PowerShell from its folder:

```powershell
Unblock-File .\Komando-*-x64.exe
```

If your company blocks unknown programs entirely (AppLocker), this won't help. Ask your
administrator to allow it: [Komando on company computers](deployment.md) has what they need.

## macOS says Komando can't be opened

Komando isn't notarized by Apple yet. Open it once, then go to **System Settings** →
**Privacy & Security** and click **Open Anyway**. Each new version needs this once more. Or run:

```sh
xattr -dr com.apple.quarantine /Applications/Komando.app
```

## Check a download

Every file of a release from 0.9.7 on has a signature next to it, the same name with
`.minisig` added. Komando checks it before installing an update. To check a download yourself,
get [minisign](https://jedisct1.github.io/minisign/) and
[release-key.pub](../packaging/release-key.pub), then run:

```sh
minisign -V -p release-key.pub -m Komando-<version>-x64.msi
```

It should say the signature is verified and name the file in the trusted comment.

Files of releases after 1.0.0-rc3 also have a build attestation from GitHub, which shows that
GitHub built them from this repository. Check it with the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify Komando-<version>-x64.msi --repo R4cc/komando
```

## Linux requirements

Komando needs glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36 and newer) and libxcb,
libxkbcommon and libxkbcommon-x11. Desktops normally have them; on Debian and Ubuntu the packages
are `libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0`.

`./install.sh` adds Komando to your app menu for your user, in `~/.local`.

## Updates

- **Windows:** Komando offers new versions and installs them after you confirm.
- **Linux and macOS:** Komando tells you when a new version is out and opens its release page.
  You install it yourself for now.

Komando checks for new versions by asking GitHub for the latest release.

## Import your hosts

**Settings → Import** brings over:

- **Tabby** SSH and Telnet profiles.
- **MobaXterm** sessions. The importer also brings over Telnet and FTP sessions and direct RDP and VNC sessions;
  desktop sessions that use an SSH gateway are left out with an explanation. Passwords stay in
  MobaXterm.
- **OpenSSH**: the hosts in your `~/.ssh/config`, with their ProxyJump routes and forwards.

## First start

1. **The welcome tour** lets you add or import hosts right away. Choose **Next** to review
   preferences or **Skip tour** to open a local shell from the sidebar. If you skip vault setup,
   Komando asks for a master password when you first save a password or key.
   **Settings → About → Welcome tour** includes guides to the minimap and remote desktops.
2. **Click Add host**, give the host a name and the server's address, and click
   **Add host**. Your first host goes into a new project. The host's **Sign-in** tab sets a key,
   an SSH agent or a fixed user name.
3. **Click the host to connect.** Komando asks for your user name and password. Check the
   server's fingerprint the first time before accepting it, and tick **Remember for this host**
   to save the password in the vault.

## Where your data lives

| System | Folder |
|---|---|
| Windows | `%APPDATA%\Komando` |
| Linux | `~/.config/Komando` (or `$XDG_CONFIG_HOME/Komando`) |
| macOS | `~/Library/Application Support/Komando` |

Your projects, hosts, settings and the encrypted vault are all stored there. So are copies of your
hosts and projects from the last seven days you used Komando, in `backups`. If the file is ever
damaged, Komando goes back to the newest copy and tells you.

## Uninstall

- **Windows:** remove Komando under **Settings → Apps**, or delete a portable `komando.exe`.
- **Linux:** run `./uninstall.sh` from the unpacked tarball. It removes the program, menu entry
  and icon from `~/.local`. Without the folder, delete these by hand:
  - `~/.local/bin/komando`
  - `~/.local/share/applications/komando.desktop`
  - `~/.local/share/icons/hicolor/512x512/apps/komando.png`
- **macOS:** drag Komando from Applications to the Trash.

Your hosts, settings and vault stay in the [data folder](#where-your-data-lives). Delete that
folder too to remove them. On Linux and macOS, terminal output copied as a `.txt` file is kept in
`~/.cache/Komando` or `~/Library/Caches/Komando`.
