# Komando on company computers

For administrators who review Komando, roll it out or manage it.

## Before you start

- **License:** companies of any size can use Komando for their internal business operations for
  free, under the [PolyForm Internal Use License 1.0.0](../LICENSE). An
  additional permission covers work for customers, such as managing their servers. Selling Komando
  or distributing it outside your company isn't permitted. Noncommercial use and sharing are covered by the
  PolyForm Noncommercial License 1.0.0, in the same file.
- **Code signing:** the Windows files have no Authenticode signature and the macOS app isn't
  notarized. Application control such as AppLocker or App Control for Business needs a rule by file
  hash, renewed for each version, or by path for an install in `Program Files`. A path rule is
  only safe where users can't write.
- **Check what you deploy:** see [Check a download](install.md#check-a-download). Each release
  after 1.0.0-rc4 also has a [software bill of materials](install.md#software-bill-of-materials).
- **Security:** [SECURITY.md](../SECURITY.md) says how to report a vulnerability, how quickly to
  expect an answer, how dependencies are watched and which known advisories apply.

## Install on Windows

For all users, without any windows, from an elevated prompt:

```bat
msiexec /i Komando-<version>-x64.msi /qn ALLUSERS=1
```

Installing a later version the same way replaces the earlier one. Close Komando first. To remove it:

```bat
msiexec /x Komando-<version>-x64.msi /qn
```

Hosts, settings and the vault are in each user's data folder and stay.

## Policies

Policies switch features off, or limit them, for every user of a computer. Komando reads them when it starts, shows
the setting as managed by the organization, and leaves the user's own choice as it was for when
the policy is lifted.

| Policy | Effect |
|---|---|
| Disable updates | Komando never asks GitHub for new versions and never installs one. You roll them out. |
| Disable usage statistics | The daily usage ping is never sent, and users aren't asked about it. It is off by default. |
| Disable command history | Commands typed in sessions aren't saved. Any saved earlier stay until the user deletes them. It is off by default. |
| Disable saved passwords | Passwords aren't saved in the vault, so users type them each time or sign in with a key or an SSH agent. Keys can still be saved. Passwords saved earlier stay and still work. |
| Disable Telnet | Telnet sessions don't open. Telnet sends everything unencrypted. |
| Disable FTP | FTP sessions don't open, with or without TLS. SFTP isn't affected. |
| Disable outdated SSH encryption | Komando refuses SSH servers that support nothing newer than SHA-1 or CBC, and never signs in with SHA-1. Without the policy it asks once per server. |
| Disable accepting changed host keys | If an SSH server's host key isn't the trusted one, Komando refuses to connect and doesn't offer to trust the new key. Remove the old one first, in **Settings → Security & privacy** or in `known_hosts`. |
| Limit how long the vault stays unlocked | The vault locks after at most this many minutes without use, at least 5. Users can choose a shorter time. |

The first three need a version after 1.0.0-rc3, the others one after 1.0.0-rc4. Earlier versions
ignore them.

**Windows:** copy [`komando.admx`](../packaging/policy/komando.admx) and
[`en-US/komando.adml`](../packaging/policy/en-US/komando.adml) to your central store or
`C:\Windows\PolicyDefinitions`. The policies are under **Administrative Templates → Komando**, for
computers and users; either one is enough. They set these DWORD values to `1` in
`SOFTWARE\Policies\Komando` under `HKLM` or `HKCU`:
`DisableUpdates`, `DisableUsageStatistics`, `DisableCommandHistory`, `DisableSavedPasswords`,
`DisableTelnet`, `DisableFtp`, `DisableOutdatedSsh`, `DisableChangedHostKeys`. The limit is the
number of minutes in `VaultAutoLockMinutes`. If it is set for both, the shorter one counts.

**Linux and macOS:** create `/etc/komando/policy.toml`, or
`/Library/Application Support/Komando/policy.toml` on macOS. It should be writable only by root and
readable by everyone:

```toml
disable_updates = true
disable_usage_statistics = true
disable_command_history = true
disable_saved_passwords = true
disable_telnet = true
disable_ftp = true
disable_outdated_ssh = true
disable_changed_host_keys = true
vault_auto_lock_minutes = 15
```

If this file, or one of the registry values, is there but can't be read, Komando treats the policy
as set. For the file that means all of them, with a limit of 5 minutes. The log says which policies apply.

These policies are for managing Komando, not a security boundary: someone who can run their own
programs can also run another SSH client.

## Network access

| Destination | Used for | Switch it off |
|---|---|---|
| Servers the user connects to | Sessions | |
| `api.github.com`, `github.com` and the `githubusercontent.com` hosts it redirects to | Update checks and downloads (HTTPS) | Disable updates |
| `aptabase.com` hosts | Usage statistics, only if the user opts in (HTTPS) | Disable usage statistics |

Komando has no account and no server of its own.

## What security software may notice

- **Updates of an MSI install** run a hidden PowerShell with an encoded command, which waits for
  Komando to close, starts `msiexec` and opens Komando again. Endpoint protection can flag that
  pattern, and PowerShell's Constrained Language Mode blocks it. Disable updates and roll out the
  MSI yourself to avoid it.
- **While a remote desktop has the focus** on Windows, a keyboard hook passes keys such as the
  Windows key on to it ([why](adr/0013-remote-desktops-take-system-keys-with-a-keyboard-hook.md)).

## Data and backups

Everything is in the user's [data folder](install.md#where-your-data-lives), which roams with the
profile on Windows. Include it in your backups: `vault.json` holds the saved passwords and keys,
encrypted with a master password that nobody can reset.

Komando keeps a copy of the hosts and projects for each of the last seven days it was used, in
`backups` in the same folder. If the file is damaged, it goes back to the newest copy and says so. To
go back to one by hand, close Komando and copy it over `library.toml`. The vault isn't copied.
