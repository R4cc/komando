# Security

## Report a vulnerability

Please report it privately through
[GitHub's security advisories](https://github.com/R4cc/komando/security/advisories/new), not in a
public issue. Include the version (**Settings → About**), your operating system and the steps to
reproduce it. Leave out real passwords, keys and server addresses.

## Supported versions

Fixes go into the next release. Only the
[latest release](https://github.com/R4cc/komando/releases/latest) is supported.

## How Komando protects your data

- Saved passwords and keys are in a vault encrypted with your master password
  ([design](docs/adr/0004-master-password-vault.md)). They are never written to the settings, the
  hosts file or project exports.
- Server fingerprints are checked on every SSH connection. If a key changed, Komando warns you and
  connects only if you decide to trust the new one.
- An FTP server's TLS certificate has to be vouched for by an authority your system trusts, or be one
  you chose to trust. A remote desktop's certificate is always one you chose to trust.
- Updates on Windows install only if they are signed with the project's release key, which isn't
  kept on GitHub ([check a download yourself](docs/install.md#check-a-download)).
- [Privacy](docs/privacy.md) lists everything Komando sends and keeps.
