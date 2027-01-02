# Remote desktops over RDP and VNC

## Set one up

Click **+** beside a host's tabs and choose **Set up RDP…** or **Set up VNC…**. Check the
port and sign-in details, then click **Save**. The desktop appears as a tab on the host.
Komando saves any password you enter here in the vault.

To change a protocol later, or switch it off, edit the host and go to **Sessions**. There you can
also choose what a click on the host opens, and switch off the terminal of Windows hosts that
have no SSH.

## Inside Komando

A desktop opens as a tab of its host, beside its terminal and files, with keyboard and mouse
input, scaling to fit, and reconnect. Drag the tab out of the window to give the desktop a
window of its own.

Text you type arrives as the characters you typed, whatever keyboard layout the remote side
uses. Shortcuts with Ctrl or Alt (Cmd or Option on a Mac) are sent over RDP as the key that
types that character in your keyboard layout, so with the same layout on the remote side,
Ctrl+Z on a German keyboard is Ctrl+Z there too. VNC sends the character itself.

A desktop you can't see, because its tab isn't shown or the window is minimized, saves bandwidth and
work on both sides: VNC soon slows to a picture every few seconds, and RDP stops after about a minute
if the server supports it. Both go on as soon as you go back to the desktop.

## Direct or through SSH

A desktop connects either directly or through a tunnel on the host's SSH connection, which
reaches the desktop port on that same machine: its terminal's, or its files' if it has no
terminal. New desktops connect directly, like other viewers, because many SSH servers refuse
tunnels. Classic VNC sends the screen, your keystrokes and the clipboard unencrypted, so turn on
**Through the host's SSH session** for a VNC desktop on a network you don't trust. Connect the
terminal (or files) first; a desktop that's waiting for it then connects automatically.

## Shared clipboard

Copy and paste plain text between your computer and an RDP or VNC desktop.

- **Share text with this PC** in the desktop toolbar switches sharing off for that desktop.
- **View only** pauses sharing.
- A password or key copied from the vault isn't shared on its own: the desktop's server could
  read it without anything being pasted. Click **Share copied password** (or key) in the
  desktop toolbar to paste it there.
- VNC servers may differ in how they handle non-ASCII text.

## Security

RDP certificates are checked before any credentials are sent. New or changed certificates ask
for your trust.

**Settings → Remote desktop** controls RDP resizing and VNC sharing. Remembered certificates are
in **Settings → Security & privacy**.

## What's supported

| | Supported | Not supported yet |
|---|---|---|
| **RDP** | TLS, NLA with NTLM | Audio and drive redirection, RD Gateway, Kerberos |
| **VNC** | No authentication, classic VNC passwords | VNC over TLS / VeNCrypt |

- [Sharing a project](../README.md#features) shares its SSH settings only, not its desktops.
- The MobaXterm importer brings over direct RDP and VNC sessions.
- On Windows, a keyboard hook sends Windows keys to the remote desktop. This isn't available on
  Linux and macOS yet.
