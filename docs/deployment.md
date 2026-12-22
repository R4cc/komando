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
- **Check what you deploy:** see [Check a download](install.md#check-a-download).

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

These need a version after 1.0.0-rc3.

Policies switch features off for every user of a computer. Komando reads them when it starts, shows
the setting as managed by the organization, and leaves the user's own choice as it was for when
the policy is lifted.

| Policy | Effect |
|---|---|
| Disable updates | Komando never asks GitHub for new versions and never installs one. You roll them out. |
| Disable usage statistics | The daily usage ping is never sent, and users aren't asked about it. It is off by default. |
| Disable command history | Commands typed in sessions aren't saved. Any saved earlier stay until the user deletes them. |

**Windows:** copy [`komando.admx`](../packaging/policy/komando.admx) and
[`en-US/komando.adml`](../packaging/policy/en-US/komando.adml) to your central store or
`C:\Windows\PolicyDefinitions`. The policies are under **Administrative Templates → Komando**, for
computers and users; either one is enough. They set these DWORD values to `1` in
`SOFTWARE\Policies\Komando` under `HKLM` or `HKCU`:
`DisableUpdates`, `DisableUsageStatistics`, `DisableCommandHistory`.

**Linux and macOS:** create `/etc/komando/policy.toml`, or
`/Library/Application Support/Komando/policy.toml` on macOS. It should be writable only by root and
readable by everyone:

```toml
disable_updates = true
disable_usage_statistics = true
disable_command_history = true
```

If this file, or one of the registry values, is there but can't be read, Komando treats the policy
as set. For the file that means all three. The log says which policies apply.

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
