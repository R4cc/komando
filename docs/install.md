# Installing Komando

<p>
  <a href="https://get.microsoft.com/installer/download/9pfr7gf2gznc?referrer=appbadge"><img src="https://get.microsoft.com/images/en-us%20dark.svg" width="200" alt="Download from the Microsoft Store"></a>&nbsp;&nbsp;<a href="https://github.com/R4cc/komando/releases/latest"><img src="../assets/badge-github-releases.svg" width="200" alt="Download latest release from GitHub Releases"></a><br>
  <a href="https://github.com/R4cc/komando/releases/download/v1.0.0/Komando-1.0.0-x64.msi"><img src="../assets/badge-windows.svg" width="130" alt="Download Komando for Windows (x64 MSI installer)"></a>&nbsp;&nbsp;<a href="https://github.com/R4cc/komando/releases/download/v1.0.0/Komando-1.0.0-macos-arm64.dmg"><img src="../assets/badge-macos.svg" width="130" alt="Download Komando for macOS (Apple Silicon DMG)"></a>&nbsp;&nbsp;<a href="https://github.com/R4cc/komando/releases/download/v1.0.0/Komando-1.0.0-linux-x86_64.tar.gz"><img src="../assets/badge-linux.svg" width="130" alt="Download Komando for Linux (x86_64 tar.gz)"></a>
</p>

Get the latest release from the
[releases page](https://github.com/R4cc/komando/releases/latest) and pick a file under **Assets**:

| System | File | How |
|---|---|---|
| **Windows** (recommended) | `Komando-<version>-x64.msi` | Installs for you without admin rights, or for every user. Updates from inside the app after you confirm; an install for every user needs administrator approval. |
| **Windows**, portable | `Komando-<version>-x64.exe` | One file, nothing to install. |
| **Linux** x86_64, X11 and Wayland | `Komando-<version>-linux-x86_64.tar.gz` | Run `./install.sh`, or `./komando` from the folder. |
| **macOS 12+**, Apple Silicon | `Komando-<version>-macos-arm64.dmg` | Drag Komando to Applications. |

Komando is also in the [Microsoft Store](https://apps.microsoft.com/detail/9PFR7GF2GZNC) as Komando Terminal.
The Store edition requires Windows 11 x64. The Store manages updates and
**Run as administrator** is disabled for local shells.

## Windows warns about a download

[SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)
can warn about unfamiliar files, even signed ones. Check the EXE or MSI under **Properties →
Digital Signatures** or run this in PowerShell from the download folder, using the exact filename.

```powershell
Get-AuthenticodeSignature -LiteralPath .\Komando-1.0.0-rc3-x64.msi |
    Select-Object Status, @{Name='Publisher'; Expression={$_.SignerCertificate.Subject}}
```

`NotSigned` means Windows has no verified publisher for that file.
[Verify the separate Minisign signature](#check-a-download)
before running a download. Stop if verification fails, the publisher is unexpected, or your
security software reports a threat. On a managed PC, follow your organization's policy.

For a suspected false positive, record the security product, detection name, version and
SHA-256 hash (run `Get-FileHash -LiteralPath .\Komando-1.0.0-rc3-x64.msi`). Report it to the
vendor or [open an issue](https://github.com/R4cc/komando/issues/new) without private paths or
host details. Microsoft also accepts [Defender reports](https://www.microsoft.com/en-us/wdsi/filesubmission).

If your company blocks unknown programs entirely (AppLocker), ask your administrator to allow
Komando: [Komando on company computers](deployment.md) has what they need.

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

### Software bill of materials

Releases after 1.0.0-rc4 list every Rust crate built into each platform's download, with its version,
license and source, in CycloneDX JSON: `Komando-<version>-windows-x64.cdx.json`,
`-linux-x86_64.cdx.json` and `-macos-arm64.cdx.json`. Vulnerability scanners such as Grype, Trivy and
Dependency-Track read them. They have a build attestation too. The crates in `vendor/` are listed
under their upstream version, with `vendor/` in their source; Komando's changes to them are in each
one's `KOMANDO.md`.

## Linux requirements

Komando needs glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36 and newer) and libxcb,
libxkbcommon and libxkbcommon-x11. Desktops normally have them; on Debian and Ubuntu the packages
are `libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0`.

`./install.sh` adds Komando to your app menu for your user, in `~/.local`.

## Updates

- **Microsoft Store:** The Store manages updates. Open it from **Settings → About → Open Microsoft Store**.
- **Windows MSI and portable EXE:** After you confirm, Komando downloads the EXE or MSI and verifies its size,
  SHA-256 checksum and Minisign signature. Portable copies replace the EXE and restart.
  For an MSI install, a PowerShell helper waits for Komando to close, rechecks the file,
  runs Windows Installer and reopens Komando. Only an all-users install needs administrator
  approval. For a manual update, use **Release notes and downloads on GitHub** in Settings → About.
- **Linux and macOS:** Komando tells you when a new version is out and opens its release page.
  You install it yourself for now.

For downloads from GitHub, turn off **Check automatically** in Settings → About to check only when you choose.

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

For Microsoft Store installations, [Windows can redirect new files](https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-behind-the-scenes#appdata-operations-on-windows-10-version-1903-and-later)
to a private folder and remove them when you uninstall the app. Back up your data before
uninstalling.

## Uninstall

- **Windows:** remove Komando under **Settings → Apps**, or delete a portable `komando.exe`.
- **Linux:** run `./uninstall.sh` from the unpacked tarball. It removes the program, menu entry
  and icon from `~/.local`. Without the folder, delete these by hand:
  - `~/.local/bin/komando`
  - `~/.local/share/applications/komando.desktop`
  - `~/.local/share/icons/hicolor/512x512/apps/komando.png`
- **macOS:** drag Komando from Applications to the Trash.

For installations from GitHub, your hosts, settings and vault stay in the [data folder](#where-your-data-lives).
Delete that folder too to remove them. On Linux and macOS, terminal output copied as a `.txt` file is kept in
`~/.cache/Komando` or `~/Library/Caches/Komando`.
