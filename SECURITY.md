# Security

## Report a vulnerability

Please report it privately through
[GitHub's security advisories](https://github.com/R4cc/komando/security/advisories/new), not in a
public issue. Include the version (**Settings → About**), your operating system and the steps to
reproduce it. Leave out real passwords, keys and server addresses.

What to expect:

- **An answer within 5 working days** that says the report arrived.
- **An assessment within 14 days**: whether it is confirmed, how severe it is and what happens next.
- **A fix for a critical or high-severity problem within 30 days** of confirming it, in a release of
  its own if needed. Others go into the next regular release.
- **Publication** as a GitHub security advisory and in the [changelog](CHANGELOG.md) once a fixed
  version is out, naming you if you like. If a fix takes longer than 90 days, we agree on a date.

Komando is a small project without a support contract, so these are goals, not guarantees.

## Supported versions

Only the [latest release](https://github.com/R4cc/komando/releases/latest) is supported, and fixes go
into the next one. Older versions get no fixes of their own. Updates keep your hosts, settings and
vault, and companies can [roll them out themselves](docs/deployment.md).

## Dependencies

- Every crate is pinned in `Cargo.lock`. Each change to a dependency, and every Monday, a
  [workflow](.github/workflows/dependencies.yml) checks them all for known vulnerabilities, yanked
  versions, licenses and sources. Dependabot suggests updates each week.
- Five crates are patched copies in [`vendor/`](vendor), among them the SSH library,
  [russh](https://github.com/Eugeny/russh). The same workflow compares their versions with the
  RustSec database and with upstream's own advisories, and fails if one applies. The fix is then
  taken over within the times above, either with the new version or on its own. Each copy's
  `KOMANDO.md` lists what was changed, and [vendor/advisories.toml](vendor/advisories.toml) which
  advisories were dealt with that way.
- Releases after 1.0.0-rc4 come with a
  [software bill of materials](docs/install.md#software-bill-of-materials) for each platform.

### Known advisories

| Advisory | Where | Why it is open |
|---|---|---|
| [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html): RSA private keys can leak through timing (Marvin attack) | `rsa`, used for SSH sign-in with RSA keys and by the RDP library | There is no fixed version. An attacker has to time a very large number of operations with the key. Komando only uses one to sign in, once per connection, and never decrypts for others as a server would. Ed25519 and ECDSA keys, and RSA keys in an SSH agent, aren't affected. |
| [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html): `chrono` is unmaintained | Local dates and times | A notice, not a vulnerability. |

[deny.toml](deny.toml) is the list the check uses.

## How Komando protects your data

- Saved passwords and keys are in a vault encrypted with your master password
  ([design](docs/adr/0004-master-password-vault.md)). They are never written to the settings, the
  hosts file or project exports.
- Server fingerprints are checked on every SSH connection. If a key changed, Komando warns you and
  connects only if you decide to trust the new one.
- Outdated SSH encryption (SHA-1, CBC) is off. Komando asks before it connects to a server that
  supports nothing newer ([design](docs/adr/0033-outdated-ssh-algorithms-are-asked-about.md)).
- An FTP server's TLS certificate has to be vouched for by an authority your system trusts, or be one
  you chose to trust. A remote desktop's certificate is always one you chose to trust.
- Updates on Windows install only if they are signed with the project's release key, which isn't
  kept on GitHub ([check a download yourself](docs/install.md#check-a-download)).
- [Privacy](docs/privacy.md) lists everything Komando sends and keeps.
- Administrators can restrict all of this further with [policies](docs/deployment.md#policies).
