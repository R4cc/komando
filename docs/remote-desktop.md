# Remote desktops over RDP and VNC

## Set one up

A host's right-click and ⋯ menus offer RDP and VNC. Choose a protocol you haven't set up yet to
set its port, account and vault password. Once it's saved, open it from the same menu.

To change a protocol later, or switch it off to hide it from the menu, edit the host and go to
**Remote desktop**.

You can also choose what a click on the host opens, for example a desktop for Windows hosts
that have no SSH.

## Inside Komando

A desktop opens as a session under its host, with keyboard and mouse input, scaling to fit, and
reconnect.

Text you type arrives as the characters you typed, whatever keyboard layout the remote side
uses. Shortcuts with Ctrl or Alt (Cmd or Option on a Mac) are sent over RDP as the key that
types that character in your keyboard layout, so with the same layout on the remote side,
Ctrl+Z on a German keyboard is Ctrl+Z there too. VNC sends the character itself.

## Direct or through SSH

A desktop connects either directly or through a tunnel on the host's SSH session, which reaches
the desktop port on that same machine. VNC uses the tunnel by default, because classic VNC sends
screen traffic unencrypted. Connect the SSH session first; a desktop that's waiting for it then
connects automatically.

## Shared clipboard

Copy and paste plain text between your computer and an RDP or VNC desktop.

- **Share text with this PC** in the desktop toolbar switches sharing off for that desktop.
- **View only** pauses sharing.
- VNC servers may differ in how they handle non-ASCII text.

## Security

RDP certificates are checked before any credentials are sent. New or changed certificates ask
for your trust.

**Settings → Remote desktop** controls RDP resizing, VNC sharing and remembered certificates.

## What's supported

| | Supported | Not supported yet |
|---|---|---|
| **RDP** | TLS, NLA with NTLM | Audio and drive redirection, RD Gateway, Kerberos |
| **VNC** | No authentication, classic VNC passwords | VNC over TLS / VeNCrypt |

- [Sharing a project](../README.md#features) shares its SSH settings only, not its desktops.
- The MobaXterm importer brings over direct RDP and VNC sessions.
- On Windows, a keyboard hook sends Windows keys to the remote desktop. This isn't available on
  Linux and macOS yet.
