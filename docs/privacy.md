# Privacy

Komando runs on your computer and has no account or server of its own. This page lists
everything it sends over the internet besides your own connections, and what it keeps on your
computer.

## What Komando sends

### Update checks (on by default)

Microsoft Store installations get updates through the Store and skip Komando's GitHub update checks.

On other installations, a few seconds after it starts, Komando asks GitHub (`api.github.com`) for the latest release.
Updates also download from GitHub, and nothing is installed without asking. GitHub sees the
request like any other web request, including your IP address. Switch it off in
**Settings → About → Check automatically**.

### Usage statistics (off unless you switch them on)

After the welcome tour, Komando asks once whether to share usage statistics. The switch starts
off. Switched on, official release builds send one event a day to
[Aptabase](https://aptabase.com), so the developers can estimate how many people use Komando and
which platforms to support. Each event holds:

- the Komando version,
- the operating system's name (Windows, Linux or macOS),
- the time,
- a random ID that changes with every event, so events can't be linked to each other.

Aptabase works out an approximate location (country and region) from the request's IP address
and, by its own account, doesn't store the address
([Aptabase privacy policy](https://aptabase.com/legal/privacy)).

Komando never sends terminal commands or output, credentials, hosts, addresses, user names or a
lasting device ID. Change your choice at any time in **Settings → Security & privacy → Share
usage statistics**. Builds made without an Aptabase app key, such as your own builds, never send it.

## What Komando keeps on your computer

Everything is in Komando's data folder: `%APPDATA%\Komando` on Windows, `~/.config/Komando` on
Linux and `~/Library/Application Support/Komando` on macOS. **Settings → About → Open folder**
opens it. For Microsoft Store installations, Windows can keep new files in a private folder
for the app and remove them on uninstall. See [Where your data lives](install.md#where-your-data-lives).

- **Settings, projects and hosts**, in TOML files.
- **Backups** of your projects and hosts from the last seven days you used Komando (`backups`). A host
  you delete stays in them until they are replaced. They hold no passwords or keys.
- **The vault**: saved passwords and keys, encrypted with your master password.
- **A remembered unlock** (`vault-unlock.bin`), on Windows only, if the vault locks after a set time
  rather than at every restart. It holds the vault's key, not your master password, encrypted for your
  Windows account: until it expires, programs running as you could use it to open the vault. Set
  **Lock the vault after** to **Until restart** to keep none.
- **Trusted server keys** (`known_hosts`) and the certificates you chose to trust for remote desktops
  (`rdp_certificates`) and FTP servers (`ftp_certificates`).
- **Command history**, if switched on: the commands you type in each host's SSH sessions, in plain
  text. It is off unless you switch it on in **Settings → Terminal**, where you can also delete it.
  Up to 1.0.0-rc4 it was on from the start, and it stays on after an update from one of those
  versions.
- **Servers you allowed outdated SSH encryption for** (`outdated_ssh_servers`): their addresses.
  Forget them in **Settings → Security & privacy**.
- **Logs** (`logs/komando.log`), for troubleshooting.

None of it leaves your computer unless you share it yourself, for example by exporting a
project.

## On a company computer

Your organization can switch off update checks, usage statistics, command history and other
features for you. The setting then says it is managed by your organization ([details](deployment.md#policies)).

## Questions

Open an issue on [GitHub](https://github.com/R4cc/komando/issues).
