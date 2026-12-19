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
- **The vault**: saved passwords and keys, encrypted with your master password.
- **Trusted server keys** (`known_hosts`) and trusted remote desktop certificates.
- **Command history**, if switched on: the commands you type in each host's sessions, in plain
  text. Switch it off or delete it in **Settings → Terminal**.
- **Logs** (`logs/komando.log`), for troubleshooting.

None of it leaves your computer unless you share it yourself, for example by exporting a
project.

## Questions

Open an issue on [GitHub](https://github.com/R4cc/komando/issues).
