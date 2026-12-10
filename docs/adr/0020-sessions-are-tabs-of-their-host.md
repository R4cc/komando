---
status: accepted, amended by ADR 0030 (tabs in a Split View)
---

# A Host's Sessions are tabs in the title bar, and Files is a Session of its own

A Host used to be an SSH Host with things attached: the SFTP File Browser was a panel beside its
terminal on the terminal's connection, Remote Desktops were opened from its menu, and every
Session beyond the first got a row under the Host in the sidebar (ADR 0005, ADR 0012). Switching
between a Host's terminal, its files and its desktop meant a menu or a hunt through those rows,
and a server that allows SFTP only (`ForceCommand internal-sftp`, chrooted accounts) couldn't be
browsed at all, because the File Browser needed a shell first.

Now each Host offers **Session types**: Terminal (SSH), Files (SFTP), RDP and VNC, switched on
in the host form's **Sessions** page, one of them its default. The title bar shows the shown
Host's tabs: a main tab for each type it offers, in that order, each followed by any further
Sessions of that type ("Terminal 2"), and a **+** with every type. A click on the Host in the
sidebar shows the Session last shown for it, or opens its default. The sidebar lists each Host
once, never its Sessions.

A Files Session connects on its own, signed in through the Host's Jump Hosts like its terminal,
but asks for no shell and no terminal: the connection carries only SFTP channels and Remote
Desktop tunnels. Its tab shows the connection log while it connects (and its questions: Host
Key, passwords) and once it drops; the File Browser fills the pane while it is connected.

## Considered

- **One sidebar entry per protocol** (`web01 (SSH)`, `web01 (SFTP)`), as MobaXterm and Termius
  have. Every setting of a Host (address, Credential, Jump Hosts, Host Key, Project Defaults,
  Command History) would be copied per entry and drift apart, and the sidebar would stop
  listing machines (ADR 0005).
- **Types as rows or a launcher under the Host in the sidebar.** Kept the sidebar busy and the
  switch away from where the user looks.
- **The File Browser borrowing the terminal's connection.** No second sign-in, but no Files
  without a terminal, and no SFTP-only servers. Reusing a connected terminal's connection can
  come later as an optimization.

## Consequences

- A main tab stays while its Session is closed, dimmed: a click opens it. Its × shows while it
  is connected and only disconnects it, keeping its output; right-click → Close session discards
  it. A Files (or FTP) main tab's × closes it instead: it has no output to keep, and a
  disconnected one would only linger in the Host's count of Sessions. Another Session's × closes
  it. A Remote Desktop has only its main tab.
- **+** opens a type's main tab, or another Session of it while the main one is connected. A
  type the Host doesn't offer opens its settings (a Remote Desktop's own setup dialog, or the
  Sessions page with that type switched on), listed after the types it offers; **Edit
  sessions…** at the end opens the Sessions page as it is.
- The Sessions page lists the Host's types on the left, in tab order, and the picked one's
  settings on the right: its switch, whether a click on the Host opens it, and its connection and
  security. **Add session** adds a type not listed yet; a type switched off stays listed until
  removed. The terminal and files have no settings of their own there: they link to the pages
  that hold theirs (Sign-in, Jump hosts, Port forwards, Terminal). The host form is larger than
  the project form to fit the two columns, on every page so it doesn't jump between them.
- Tabs that don't fit drop to their icons first, then the strip keeps as many as fit, always
  with the shown one, and a "+N" chip opens a panel of all of them over the Session. Too narrow
  for even the shown tab, the chip and the + together, the + goes. The panel
  lies over the pane rather than making the title bar taller, so the terminal is never resized
  for looking at tabs.
- Ctrl+Tab goes through the shown Host's open tabs, no longer through every Session in sidebar
  order. Moving between Hosts is the sidebar's and quick connect's.
- The sidebar row shows how many Sessions a Host has when it has several and all are quiet, and
  the state that needs a look otherwise (connecting, failed, output out of sight). Its keyboard
  navigation has no Session rows to step into.
- Split View and a Remote Desktop's own window are dragged from tabs, as they were from rows. (ADR 0031 later made
  every Session movable to another Window this way.)
- The File Browser beside the terminal is gone, and with it its width setting. Ctrl+Shift+E
  switches between a Host's terminal and its files. "Terminal here" in a file's or folder's
  menu takes the Host's terminal to that folder: `cd` at its prompt, or typed after sign-in when it connects.
- Port Forwards, Agent Forwarding, Startup Commands and Command History belong to the terminal,
  so a Files Session opens none of them. A Remote Desktop through SSH may tunnel through either
  connection, so it works for a Host that offers Files but no terminal.
- `library.toml` moves to version 2 (`terminal`, `files`, `opens = "sftp"`) and `tabs.toml` to
  version 2 (Files tabs) under ADR 0019. Existing Hosts offer Terminal and Files; RDP and VNC
  only where they are already set up, which used to be offered in the menu before setup.
- Project Files and the Tabby import carry no Session types: their Hosts offer Terminal and
  Files, as before. The MobaXterm import could now bring SFTP sessions over as Hosts that open
  Files.
