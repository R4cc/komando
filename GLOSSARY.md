# Komando

A terminal and remote desktop client for Windows 11, Linux and macOS, organized by Project and with saved credentials.

## Organization

**Project**:
A named group of Hosts that belong together, such as one application or one environment ("Atlas Production"). It sets defaults that its Hosts inherit.
_Avoid_: Workspace, folder, group

**Host**:
A saved machine with an address, SSH settings, the Session Types it offers and how it looks (icon, color). A Host can belong to more than one Project.
_Avoid_: Profile, server, connection, bookmark

**Jump Host**:
A machine Komando signs in to on the way to a Host, because the Host can't be reached directly
from this PC: an address, port, user and optional password, typed in where it is used. It is
not a Host. A Host can be reached through several Jump Hosts, signed in to one after another.
_Avoid_: Bastion, proxy, ProxyJump, gateway

**Project Default**:
A setting a Project gives its Hosts: user, Project Credential, Agent Forwarding, Jump Hosts,
Port Forwards, Startup Commands. Each Host takes it, sets its own, or switches it off. Jump Hosts, Port
Forwards and Startup Commands add up instead: a Host goes through the Project's Jump Hosts first (unless it switches them off), then
its own.
_Avoid_: Inherited setting, project setting

**Project File**:
A `.komando` file made by "Share project…": a Project with its Hosts, their users, Jump Hosts,
Port Forwards and Startup Commands, and no Credential. Importing it on another PC adds the Project there.
_Avoid_: Export, backup, profile

**Host Key**:
The public key a Host's server presents to prove its identity. It is trusted on first connection and checked on every connection after that.
_Avoid_: Fingerprint (that is only its display form), known host

## Running sessions

**Local Shell**:
A saved local shell, such as PowerShell or cmd on Windows or the login shell on Linux and macOS, that Komando can start. It belongs to a Project or stands alone. Standalone ones are managed in Settings → Local shells, where they can be hidden from the sidebar.
_Avoid_: Local profile

**Session**:
A terminal (SSH or Telnet), Files (SFTP or FTP) or Remote Desktop running for a Host, or a terminal running for a Local Shell or a Serial Port; a Host or Local Shell can have several Sessions. A disconnected Session keeps its terminal output, connection log or last desktop picture and reconnects in place. An SSH or Telnet Session whose connection was lost (the network or the server went away, rather than the shell ending or a sign-in failing) reconnects in place by itself, for up to ten minutes.
_Avoid_: Connection, shell, instance

**Session Type**:
What a Host's Session is: Terminal (SSH), Files (SFTP), Telnet, FTP, RDP or VNC. A Host offers the types switched on in its Sessions settings (a Remote Desktop once it is set up), and one of them is its **Default Session**: what a click on the Host opens.
_Avoid_: Protocol (that is how a Session Type connects), connection type

**Tab**:
A Session's place in the title bar, among the shown Host's (or Local Shell's), or in a Split View in its pane's own row. Each Session Type the Host offers has a main tab, there even while its Session is closed; further Sessions of a type get tabs after it ("Terminal 2"). The sidebar lists the Host once, never its Sessions.
_Avoid_: Session row, sub-session

**SSH Session**:
A terminal Session connected to a Host. The shell runs on the remote machine; no local shell is involved.

**Files Session**:
A Session browsing a Host's files over SFTP in its File Browser, on a connection of its own signed in without a shell, so it also works on servers that allow SFTP only. While that connection signs in, it browses on the connection of the Host's connected SSH Session, if one leads to the same place as the same users, and moves to its own once it is up.
_Avoid_: SFTP session, file manager

**Telnet Session**:
A terminal Session connected to a Host's Telnet server, for devices without SSH. It connects
straight to the Host's address and signs in at the device's own prompt; nothing is encrypted.
_Avoid_: Telnet connection, raw session

**FTP Session**:
A Session browsing a Host's FTP server in a File Browser, over FTPS (explicit TLS) unless the
Host switches TLS off. It signs in with the FTP account of its own the Host keeps, not the SSH
user, and connects straight to the Host's address. Its terminal shows only the connection log.
_Avoid_: FTP connection, FTPS session (FTPS is how it connects)

**Local Session**:
A Session of a Local Shell, running on this computer itself.

**Serial Port**:
A serial port on this PC, usually a USB-to-serial cable to a device's console port, listed in
the sidebar's Serial section while it is plugged in. Its settings (speed, data bits, parity…)
are remembered for the cable.
_Avoid_: COM port (that is its name on Windows), console port (that is the device's end)

**Saved Serial Port**:
A Serial Port saved to the sidebar with a name, shown even while its cable is out. It never
belongs to a Project.
_Avoid_: Serial profile, serial host

**Serial Session**:
A terminal Session on a Serial Port. A port has at most one.
_Avoid_: Serial connection, console session

**Remote Desktop**:
A Host's graphical desktop reached over RDP or VNC, directly or through that Host's SSH connection (its terminal's or its files'). Each Remote Desktop runs in its own Session, one of the Host's tabs, and moves between Windows like any other Session.
_Avoid_: External viewer, remote screen

**Startup Commands**:
Lines Komando types into an SSH Session's shell once it is ready, as if the user typed them. A
Project's run first, then the Host's own. Each is typed once the shell goes quiet, or, if it
has a **Wait for** text, once that text appears after the previous one (a root prompt after
`sudo -i`). One never answers a password question: Komando stops there for the user.
_Avoid_: Init script, login script, RemoteCommand, expect/send

**Port Forward**:
Connections to a port carried through a Host's SSH Session while it is connected. **Local**: a
port on this computer reaches an address from the Host's side. **Remote**: a port on the Host
reaches an address from this computer's side. **SOCKS**: a SOCKS5 proxy on this computer whose
connections leave from the Host. Each listens on loopback only unless it is opened to the
network. A Project's open first, then the Host's own.
_Avoid_: Tunnel (that is a Remote Desktop's route through SSH), port mapping, -L/-R/-D

**Scrollback**:
All output a Session has received and still holds, from its first line to its current screen.
_Avoid_: History, buffer, log

**Scrollback Search**:
Finding text in a Session's Scrollback from the search bar over its output, which highlights every match and steps through them from the newest up.
_Avoid_: Grep, filter

**Command Mark**:
A line the user entered in a Session (prompt and command), remembered so the command rail can list it and jump back to it. It lasts as long as the line is in the Scrollback.
_Avoid_: Bookmark, history entry

**Command History**:
The commands entered in a Host's SSH Sessions, each with its date, time and the address it was
entered on, kept on this PC per Host for as long as the Host exists. Unlike the shell's own
history it holds only what was typed in Komando, whoever else uses the server.
_Avoid_: Log, audit log, shell history

**Predictive Echo**:
What is typed in an SSH or Telnet Session drawn at once, dimmed, before the server's echo comes
back, and replaced by the echo when it does. It is drawn over the terminal and never becomes part
of its Scrollback.
_Avoid_: Local echo (that is a Serial Session's own echo of what is typed), typeahead

**Window**:
One of Komando's windows. All are alike: each has the whole sidebar and every open Session's
tabs, and shows Sessions of its own choosing, with its own Split View. A Session is drawn in one
Window at a time; another Window that has it selected shows that it is in another Window.
Closing a Window ends none of its Sessions.
_Avoid_: Main window, own window, detached window

**Split View**:
Two Sessions shown side by side, made by dragging a sidebar item or a Tab onto a half of the
terminal area. Each pane has its own row of tabs over it, and its tabs change only that pane. The divider between them sets how much room each gets. It comes back when either of its
Sessions is activated, and ends when one is discarded or it is closed.
_Avoid_: Pane layout, tiling

**File Browser**:
What a Files Session shows: a Host's folders and files, with uploads, downloads and Favorites. Each Files Session has its own.
_Avoid_: File manager, explorer, SFTP window, SFTP panel

**Favorite**:
A saved remote folder in the File Browser, either for every Host or for one Host only.
_Avoid_: Bookmark (that is a Command Mark's old name), shortcut

**Transfer**:
A download or upload started from a File Browser, or a copy from one File Browser's server to another's (dragged between the panes of a Split View), listed under Transfers in the sidebar with its outcome.
_Avoid_: Job, task

## Secrets

**Vault**:
The encrypted store that holds every Credential. It is locked until the Master Password is entered.
_Avoid_: Keychain, keystore, password manager

**Master Password**:
The single password that unlocks the Vault. Komando asks for it only when something needs the Vault, never just to start.

**Credential**:
A secret in the Vault used to authenticate: a password, or a private key with its optional passphrase. One Credential can be shared by many Hosts.
_Avoid_: Secret, login, identity

**Project Credential**:
The Credential a Project's Hosts use by default unless a Host sets its own.
_Avoid_: Project password, default login

**SSH Agent**:
A program on this computer that holds private keys and signs with them for Komando, which never
sees the keys: `ssh-agent`, Pageant, 1Password, Bitwarden, KeePassXC, Secretive or a hardware
key's. Komando offers its keys after a saved key and before passwords. A Host can offer any of
them, only one, or none. Its keys are not Credentials and are not in the Vault.
_Avoid_: Identity agent, key agent, keychain

**Agent Forwarding**:
Letting programs on a Host (`git`, `ssh`) sign in with the SSH Agent's keys while its SSH
Session is connected. Off unless the Project or Host switches it on; never to Jump Hosts.
_Avoid_: `-A`, ForwardAgent

## Appearance

**App Theme**:
Light or dark mode for Komando's chrome: sidebar, dialogs and settings. (Setting name
`app_theme`; the UI calls it **Mode**.)

**Theme**:
A named appearance for one mode, covering the app's colors, default fonts, corner rounding
and shadows (Graphite, Walnut, Sage, …). The user picks a Theme for each mode;
a separately chosen terminal font takes precedence.

**Terminal Colors**:
A named terminal palette for one mode: background, text, cursor, selection and the 16 ANSI
colors (Default, Campbell, Solarized Dark, …). Picked for each mode independently of the
Theme; **Match theme** derives the terminal's colors from that mode's Theme instead.
_Avoid_: Color scheme (ambiguous), terminal theme

**Terminal Theme**:
Whether the terminal follows the App Theme or always stays dark or light, which decides
whether the dark or light Terminal Colors apply. (Setting name `terminal_theme`; the UI
calls it **Terminal**, with the choices Match app, Always dark and Always light.)

## Highlighting

**Highlight Rule**:
A pattern (plain text or regex) and the colors or bold style given to output that matches it.
_Avoid_: Keyword (the file format's field name), trigger, filter

**Fill**:
What a Highlight Rule puts behind the text it matches, like a highlighter pen: off, a Tint, or a color of the user's own. Stored as the file format's `background` and `backgroundColor`; switching it off keeps the color.
_Avoid_: Background (the file format's word, also the terminal's own), badge

**Tint**:
A Fill derived from the rule's text color: the same hue, quiet, made for dark or light terminals, with the text kept readable on it.
_Avoid_: Auto background, shade

**Highlight Set**:
A named, ordered list of Highlight Rules that is imported, exported and switched on or off as a whole. Earlier rules take precedence.
_Avoid_: Profile, theme
