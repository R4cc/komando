# Features

Everything Komando does, in more detail than the [README](../README.md).

## Projects and hosts

- **Projects with colors and icons.** Each project's color and icon mark its hosts in the
  sidebar, so you can tell environments apart. A color can be a preset or any hex code.
- **Shared settings per project.** Set the default user, key or password, jump hosts and startup
  commands once. Hosts in the project inherit them unless you set their own.
- **Quick connect.** Ctrl+Shift+K, type a few letters, pick with ↑/↓ and press Enter, or
  Ctrl+Enter for another session.
- **Jump hosts.** Reach servers that sit behind others. Komando shows each hop while it connects.
- **Share a project.** Send a teammate a `.komando` file with its hosts, users, jump hosts,
  startup commands and forwards. It leaves out the passwords and keys in your vault, so check
  startup commands for anything secret before you share.
- **Port forwarding.** Local, remote and SOCKS forwards open with the host's session, set once for
  a project or per host. The session's top bar shows each forward and why one failed; click a
  local one to copy its address. Forwards listen on your computer only, unless you open them to
  the network.
- **Startup commands.** `cd /srv/app`, `sudo -i` or `tmux attach`, typed for you once the shell is
  ready. A command can wait for text first, such as the root prompt after `sudo -i`.
- **Tabs per host.** The title bar shows the host's sessions as tabs: its terminal, its files, its
  Telnet terminal, its FTP server and its remote desktops, each one click away, whether or not it is open yet. Choose which a host
  has, and which a click on it opens, in **Edit host… → Sessions**, also under **+ → Edit
  sessions…**.
- **Several sessions per host.** Ctrl+click a host, click **+** beside its tabs, or Ctrl+click a
  tab for another of that kind. Each one gets a tab of its own.
- **Reconnect in place**, with your output kept.
- **Predictive echo.** On a slow connection, what you type at an SSH or Telnet prompt shows at
  once, dimmed until the server echoes it back. Auto does this only while the echo takes 30 ms or
  longer. Change it in **Settings → Terminal input**.
- **Sidebar by keyboard.** See [Keyboard shortcuts](keyboard.md#sidebar).
- **Resizable sidebar.** Drag the gap beside it to set its width. Komando remembers it.
- **Local shells.** On Windows, PowerShell 7, Windows PowerShell, Command Prompt and your WSL
  distributions are detected; you can add Git Bash yourself. On Linux and macOS, your login shell
  is offered.

## Windows and tabs

- **Split view.** Drag a host or a tab onto the terminal to see two sessions side by side. Each side
  has its own tabs.
- **Several windows.** Ctrl+Shift+N opens another window with the same sidebar. Drag a tab out, or
  choose **Move to new window** in its right-click menu, to move a session there.
- **On launch.** Choose what Komando opens when it starts — nothing, your last windows and tabs,
  a local shell, or any saved host session (SSH, Files, Telnet, FTP, RDP, or VNC) — in
  **Settings → General**.
- **Presentation mode.** Ctrl+Shift+P makes the terminal text larger for a meeting or a screen
  share. **Settings → Appearance** sets the size, and whether it hides the sidebar and fills the screen.
- **Command history.** Komando can keep the commands you type in SSH sessions, per host, in plain
  text on your computer. It is off until you switch it on in **Settings → Terminal**. Right-click a
  host to see its history.

## Serial consoles

- **Plugged-in ports appear by themselves.** USB serial cables and built-in ports show in a
  **Serial** section of the sidebar while they are connected. Click one to open a terminal on
  it. The section is hidden when no port is plugged in or saved.
- **Settings follow the cable.** Komando remembers the speed and the other settings for each
  cable, even when Windows gives it another COM number. The first time, it uses 9600 baud, 8N1 and
  no flow control.
- **PuTTY's options.** In **Port settings…** you can set the speed, data bits, parity (including
  Mark and Space), stop bits (including 1.5) and flow control (XON/XOFF, RTS/CTS, DSR/DTR). There
  are also what Enter and Backspace send, a CR added to each LF, local echo, and a pause after each
  pasted line for consoles that drop characters. Options your system can't use are switched off,
  with the reason.
- **Send break and speed.** Both are in the port's right-click menu, on its row and on its tab.
  A new speed takes effect at once. The title bar shows the current speed and framing, such as
  `9600 8N1`; click it for the port's settings.
- **Saved ports.** **Save to sidebar…** keeps a port under a name you choose, such as "Core switch
  console". A saved port stays in the sidebar, dimmed, while its cable is unplugged. Plug the cable
  back in and its session reconnects by itself.
- **Any port by name.** Type `COM5` or `/dev/ttyS0` into quick connect, or search for "serial",
  to open a port that isn't listed.
- On Linux, your user needs to be in the group that owns the port (`dialout` on Debian and
  Ubuntu, `uucp` on Arch). Komando tells you which group when the port refuses it.

## Telnet

- **For devices without SSH.** Switch on **Telnet** in **Edit host… → Sessions** and set its port
  if it isn't 23. It opens as a **Telnet** tab of the host, beside its terminal and files, or on
  its own for a device that has only Telnet. Choose **Opens with: Telnet** to open it on a click.
- **Sign in at the device's prompt.** Komando doesn't type a user or password for Telnet; the
  device asks for them in the terminal.
- **Window size and terminal type** are sent to servers that ask, and the size again when you
  resize. Until the server echoes what you type, Komando shows it itself.
- **Send break** is in the Telnet tab's right-click menu, for console servers that pass it on to
  the device.
- Telnet connects straight to the host's address, not through its jump hosts, and sends everything
  unencrypted, passwords included. Prefer SSH wherever the device has it.

## FTP

- **For servers without SFTP.** Switch on **FTP** in **Edit host… → Sessions**: NAS boxes, web
  hosting, cameras and printers. It opens as an **FTP** tab of the host, in the same file browser
  as SFTP, with uploads, downloads, copy, move, rename and delete.
- **TLS required by default.** Komando connects with explicit FTPS (`AUTH TLS`) and refuses a
  server that doesn't offer it, before any password is sent. Switch **Require TLS** off for a
  server that only speaks plain FTP.
- **Certificates trusted once.** A certificate no authority vouches for, like a NAS box's
  self-signed one, is shown with its fingerprint the first time. Trust it and Komando remembers
  it, and warns you if it changes.
- **Its own account.** The FTP user and password are separate from SSH's. Save the password in
  your vault under the FTP settings, or let Komando ask and tick **Remember**. `anonymous` signs in
  without a password.
- **Several transfers at once**, over up to four connections to the server.
- FTP connects straight to the host's address, not through its jump hosts. Copying on the server
  goes through your computer, as FTP has no copy command.

## Remote desktops

RDP and VNC desktops open as tabs of their host, directly or through SSH, with a shared
clipboard and certificate checks. See [Remote desktops](remote-desktop.md).

## Files over SFTP

- **Files in a tab of their own**, beside the host's terminal. Ctrl+Shift+E switches between
  the two, and **Terminal here** in a file's or folder's right-click menu takes the terminal there.
- **SFTP-only servers too.** Files sign in on their own, without a shell, so servers that allow
  only SFTP work. Switch the terminal off for such a host.
- **Upload and download** files and whole folders, or drop them in from Explorer or your file
  manager.
- **Create, rename, copy, move and delete**, with sizes, dates and permissions.
- **Copy between servers.** With two hosts' files side by side in a split view, drag files or
  folders from one to the other, onto a folder or anywhere in the list. SFTP and FTP mix freely.
  The copy goes through a private temporary folder on your computer, removed when it is done.
- **Favorite folders** like `/var/log`, on every server or just one.
- **Safe with Windows names.** Remote files called `con`, or `README` and `readme` side by side,
  download without overwriting each other.

## Reading logs

- **Highlighting.** ERROR in red, WARN in orange, `Active: active` in green. Built-in rules cover
  Linux and service logs.
- **Your own rules.** Import and export rule sets in Tabby's format. See [Highlights](highlights.md).
- **Minimap.** The whole scrollback in miniature on the right edge, with errors and warnings in
  color. Drag its slider or click to jump. It sits beside the output, or over it until you need it.
- **Command rail.** A mark beside every command you ran. Click one to scroll back to it.
- **Search the scrollback.** Ctrl+Shift+F finds text or a regular expression in all of the output,
  highlights every match and marks them on the minimap.
- **Copy the whole output** as text, or as a `.txt` file to drop into Outlook or Teams. On Linux
  and macOS, the file's path goes on the clipboard instead.

## Security

- **Encrypted vault** for passwords and SSH keys: Argon2id and XChaCha20-Poly1305, locked by your
  master password. It locks itself after a time you choose, while your sessions stay connected.
- **Saves passwords for you** once they work, for one host or the whole project.
- **Sudo without retyping.** After a password sign-in, when `sudo` asks for that password, a
  hint names the account; press Enter and Komando types it. Any other key dismisses the hint.
- **Server fingerprints checked.** New hosts ask for your trust, changed keys are blocked, and
  your OpenSSH `known_hosts` is honored.
- **Outdated encryption only where you allow it.** Old network devices often support nothing newer
  than SHA-1 or CBC. Komando asks before it connects to one, once per server.
- **OpenSSH and PuTTY (`.ppk`) keys** both work.
- **SSH agents.** Sign in with keys that stay in `ssh-agent`, Pageant, 1Password, Bitwarden,
  KeePassXC, Secretive or a YubiKey. Agent forwarding is off unless you switch it on for a project
  or host.
- **Policies for company computers.** Administrators can switch off saved passwords, Telnet, FTP and
  more, and limit how long the vault stays unlocked ([details](deployment.md#policies)).

## Appearance

- **Light and dark themes**, with separate app and terminal colors.

## Windows-only for now

SSH, SFTP, remote desktops, projects, the vault and themes work on Windows, Linux and macOS.
These are Windows-only for now:

- In-place updates
- The tray icon and minimize to tray
- Completion notifications
- A Mica (blurred) or transparent window background
- Remembering the vault unlock
- WSL and administrator shells
- Copying text with its colors and styles, and copying a file itself to the clipboard
- The keyboard hook that sends Windows keys to a remote desktop
