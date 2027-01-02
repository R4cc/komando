# Changelog

All notable changes to Komando are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- **Startup:** The window opens sooner on PCs with a slow processor, most of all the first time after
  installing or updating Komando or the graphics driver.
- **Files:** Komando only asks a server about folders you can see. Subfolders are no longer listed ahead, a
  folder in a hidden tab is listed again when you go back to it, and `id` runs with the first folder you open
  and then at most once an hour for each server, not with every connection.
- **Remote desktops:** An RDP desktop that hasn't been visible for a minute stops receiving its picture, where
  the server supports it, and goes on as soon as you go back to it.
- **Files:** The delete question stays quick with thousands of files selected.
- **Title bar:** A local shell no longer has a status dot beside the window buttons. Its state still shows on
  its tab and in the sidebar.
- **Vault:** With a timed vault lock, Komando writes to disk less often while you type.

### Fixed

- **SSH:** A program that stops reading a port forward, such as a paused download through the SOCKS proxy, no
  longer freezes the terminal.
- **SSH:** Closing a session while it connects stops at once instead of signing in first.
- **SSH:** Repeated attempts at a server that stops answering no longer leave connections open.
- **SSH:** Signing in no longer hangs when the SSH agent doesn't respond.
- **Telnet:** Output keeps showing while a large paste is being sent.
- **Terminal:** Komando no longer crashes when a program deletes half of a wide character (Chinese, Japanese,
  emoji) at the start of a line.
- **Terminal:** A program that clears the screen again and again no longer makes a session's memory grow by
  hundreds of MB.
- **Terminal:** The view stays where you scrolled it while a program scrolls part of the screen.
- **Terminal:** Erasing up to the cursor on the second line also clears the first line.
- **Files:** Uploading or renaming over FTP no longer replaces a file the server leaves out of its listings,
  such as a hidden one, without asking.
- **Files:** Canceling folder transfers no longer leaves files open on the server, or partial folders on either
  side.
- **Files:** Large FTP folders on slow connections open instead of failing after 30 seconds.
- **Files:** FTP shows files whose permissions are marked with `+`, `.` or `@`, and opens folders with a quote in
  their name.
- **Files:** A file being replaced over FTP goes back to its place if the connection drops while it is moved aside.
- **Files:** Copying on a server works where its shell uses other paths than SFTP, as on some NAS devices.
- **Remote desktops:** Closing a desktop with a keyboard shortcut no longer leaves Ctrl and Shift pressed on it.
- **Remote desktops:** A desktop in a minimized or closed window no longer takes the Windows key and Alt+Tab from
  Komando's other windows.
- **Remote desktops:** The Windows key and system shortcuts reach desktops again after Komando was busy for a
  moment, without a restart.
- **Remote desktops:** A desktop that fails unexpectedly says so and can be reconnected, instead of freezing.
- **Updates:** Updating while Komando runs as administrator updates an installation for all users instead of
  adding a second copy for your account.
- **Updates:** A power cut right after an update no longer risks leaving the portable Komando unable to start.
- **Appearance:** The window keeps its Mica background after the graphics driver restarts.
- **Settings:** Fields and sliders work again after the window Settings was first opened in is closed.
- **Settings:** Settings saved by a newer Komando are no longer overwritten by an older one still running.
- **Settings:** Saving or deleting a highlight rule no longer changes another rule when a second window changed
  the list.
- **Projects:** A host moved to another project takes its remote desktop's actions, and a connection waiting for
  the vault, with it.
- **Welcome tour:** **Add host** no longer adds another "My hosts" project each time.

### Security

- **Remote desktops:** Passwords, and text copied on a VNC desktop, no longer end up in the log when detailed
  logging (`KOMANDO_LOG`) is on. If you shared such a log after an RDP sign-in, change that password.
- **Terminal:** Typing shown ahead of the server's echo no longer shows a password when something was typed before
  the question appeared.
- **Terminal:** Enter sends your password at a sudo prompt only when the hint that says so can be seen.
- **Terminal:** Output that keeps querying the terminal can no longer fill the memory, and links with extremely
  long addresses are shown as plain text.
- **SSH:** Trusting a changed host key also stops trusting the old one where a pattern such as `*.example.com` in
  Komando's `known_hosts` covered it.
- **Files:** Quitting while files are copied between servers no longer leaves them in this computer's temporary
  folder.
- **Vault:** A copied password or key is taken off the clipboard when Komando closes, not only after 30 seconds.
- **Import:** Project files, SSH configs and Tabby configurations made to use up memory are refused or cut short.
- **Terminal:** Output copied as a file is removed from the temporary folder after a day even while Komando stays
  open.

## [1.0.1] - 2027-01-01

### Added

- **Startup:** Choose what opens when Komando launches in **Settings → General → On launch** — do
  nothing, restore your last open tabs, open a local shell, or pick any project shell or host
  session (SSH, Files, Telnet, FTP, RDP, or VNC) via a searchable picker.

### Changed

- Updated dependencies.
- **Appearance:** New Windows installs now default to the Blur (Mica) window background at 100%
  transparency, and the Background setting notes that Windows disables Mica while battery or energy
  saver is on or transparency effects are off.
- **Files:** On distant servers, folders with thousands of items open up to 10 times faster, and
  deleting large folders over SFTP is more than 5 times faster.
- **Files:** Copying, moving or deleting many selected files over SFTP now works on several files at once.
  If one fails, a retry takes only the items that weren't finished.
- **Files:** On distant servers, opening a folder with thousands of links is about 5 times faster, moving or
  deleting thousands of selected files about 4 times, and transferring many small files about 3 times where the
  server says it allows more open files, as OpenSSH does.
- **Files:** Opening Files and the first download on a connection take fewer round trips.
- **Files:** The folder shown is no longer listed again without a break while many files upload into it.
- **Files:** Copying folders with many small files is much faster on servers that only allow SFTP.
- **Transfers:** Starting thousands of uploads at once no longer freezes the window for several seconds.
- **Import:** Reading a large SSH config no longer freezes the window, and choosing and reviewing
  thousands of hosts scrolls smoothly.
- **Projects:** Deleting or sharing a project with many hosts is much faster.
- **Vault:** The vault page stays responsive with hundreds of saved passwords and keys.
- **Connecting:** The window uses about 80% less CPU while a session connects and its latency is first measured.
- **Transfers:** The panel stays smooth with thousands of transfers in the list, and transfers whose size isn't
  known yet use much less CPU.
- **Startup:** With **Restore last tabs** on, switching tabs no longer waits for the disk.
- **Terminal:** Sessions use less memory: 2 to 6 MB less each, and more after making the window taller.
- **Terminal:** Searching a long scrollback no longer holds up output and typing noticeably while it is copied.
- **Terminal:** The right-click menu opens without delay after you select the whole scrollback, and programs
  that clear the screen for every update use less CPU.
- **Terminal:** On Windows, copying a large selection with colors and styles is about 6 times faster and
  needs far less memory.

### Fixed

- **Microsoft Store:** Package unplated and high-DPI icon assets indexed in `resources.pri` so the
  taskbar and Start icons render cleanly without an accent-colored square behind them.
- **Terminal:** Selecting a bracket that has no match no longer makes a terminal with a long scrollback stutter.
- **Startup:** Restored tabs that wait for the vault to be unlocked are remembered when you close Komando before
  unlocking it.
- **Startup:** **On launch** keeps opening a shell you rename and a host you move to another project.
- **Settings:** Settings changed in one window are no longer undone by a window running as administrator, or the
  other way round.
- **Quick connect:** The list of hosts shrinks to fit low windows again instead of running off the dialog.
- **Terminal:** Search finds text in output brought back with **Restore scrollback** right away.
- **Terminal:** With a full scrollback, a command's mark no longer turns up on an unrelated line of output, where
  it also kept highlight rules from coloring the line.
- **Terminal:** Shift and the mouse wheel scroll the scrollback on Windows, also in programs that use the mouse.
- **Remote desktops:** Dead keys combine with the next letter again (´ then e types é), and text composed with an
  input method reaches the desktop.
- **Remote desktops:** Shortcuts with Shift and a digit or symbol, such as Ctrl+Shift+1, keep their Shift in RDP.
- **Remote desktops:** Clearing a shared vault password no longer empties the desktop's clipboard when something
  newer was copied there.
- **Remote desktops:** A desktop that disconnects in a background tab shows its blurred last picture, not an empty
  pane.
- **Remote desktops:** On macOS, keys pressed together with Cmd no longer stay held down on the desktop.
- **Files:** Copying between servers, or on an FTP server, keeps names that this computer can't store (such as
  `12:30.log`, or `README` next to `readme` on Windows) instead of changing them without saying so.
- **Files:** Copying from one server to another over SFTP keeps permissions: scripts stay executable and private
  files stay private.
- **Files:** Copying a folder that has a named pipe or socket in it no longer blocks all transfers on servers that only
  allow SFTP. Pipes, sockets and devices are left out, as in downloads.
- **Files:** After an FTP folder couldn't be deleted completely, the next actions no longer fail or show the wrong
  result.
- **Files:** A name can be changed in upper and lower case only, such as `readme.txt` to `README.txt`, on Windows and
  macOS servers.
- **SSH:** Signing in with a saved key works again on servers that send their login banner right away.
- **SSH:** When a server hangs up while you sign in, such as during a restart, Komando says so and automatic
  reconnect keeps trying, instead of asking for a password on the closed connection.
- **SSH:** A host with several keys of the same type in `known_hosts` is trusted when any of them matches,
  instead of being reported as changed.
- **SSH:** A mistyped one-time code no longer makes Komando ask for the saved password, or say that it was
  rejected.
- **Serial ports:** On Windows, a session no longer ends when the device holds back what you type or paste
  through flow control.

### Security

- **Linux:** Updated the D-Bus library used for notifications and accessibility. A malformed message
  from another program on the same D-Bus could stop Komando from receiving messages or use up its memory.

## [1.0.0] - 2026-12-26

### Changed

- **Sidebar:** Terminal output and idle session updates no longer rebuild the sidebar or redraw the whole
  window when nothing in the sidebar changed.
- **Terminal:** Scrollback memory stays compact during long or continuous output (such as `tail -f`), and
  resizing, selecting, copying, or opening the terminal menu with a full scrollback is much faster.
- **SSH:** Signing in with a saved key skips an extra round trip, and servers that do not send SSH
  extension info no longer add a one-second delay.
- **Files:** Opening Files starts faster, uploading many small files over SFTP takes fewer round trips,
  and deleting large FTP folders runs over several connections in parallel.
- **Remote desktops:** Unchanged screen regions are no longer re-uploaded to the GPU, low- and medium-quality
  VNC sessions convert pixels directly into the frame buffer without extra memory copies, multi-rectangle
  updates land together with fewer redraws, VNC requests the next frame right away after a pause, and
  background or minimized VNC tabs pause continuous frame requests until shown again.

### Fixed

- **Files:** Opening Files on an SSH account forced into an external SFTP server no longer waits ten
  seconds before opening.
- **Terminal:** Highlight rules see full rows again regardless of cursor or selection position, search
  match highlights stay aligned during rapid output, and two rare terminal output edge cases are fixed.
- **Welcome tour:** The highlight around the new master password field is no longer cut off at the top.
- **Welcome tour:** An error under the master password fields goes away when you type again. When you open
  the tour again later, it shows the vault lock time you chose, whichever it is.
- **Vault:** Unlocking while a dialog is open no longer sends what you type to the terminal behind it.
- **Signing in:** A wrong password message for a host or remote desktop goes away when you type again.
- **Host and project forms:** An error goes away when you type in a password field, or remove or move the
  row it is about. Buttons and fields no longer move when a hint changes length.
- **Set up a session:** Closing the form without changing anything no longer asks to discard changes.
- **Connecting:** Long connection errors and addresses wrap instead of being cut off.
- **Terminal:** Connection notices no longer cover the search bar. Point at a search pattern error to read
  all of it.
- **Remote desktops:** All toolbar buttons stay in reach in narrow Split View panes.
- **Files:** "Couldn't open that folder" goes away once a folder opens, and refreshing an empty folder no
  longer blanks the list. Clicking outside the favorites keeps the name you were typing.
- **Transfers:** After you remove, cancel or retry a transfer, Escape closes Transfers instead of going to
  the terminal. The filter buttons no longer shift as counts go up.
- **Settings:** Pages open at their top. Removing a local shell asks again after you leave the page, and
  choosing its program with Browse… clears the error. Escape in the terminal font field closes the
  suggestions instead of Settings.
- **Import:** The review opens at its top and counts projects correctly when several groups go into the same
  one. The result of an earlier import is gone when you open Settings again.
- **Serial ports:** Choosing a common speed clears the error about the speed.
- **Sidebar:** The add button no longer covers a project's live count when you use the keyboard. Pressing
  Enter on the update button opens the release page once.
- **Command history:** Long host names and addresses are shortened instead of squeezing the header.
- **Accessibility:** The privacy policy link in the usage statistics question can be reached with Tab, and
  screen readers name the parity, stop bits and flow control menus.

## [1.0.0-rc6] - 2026-12-25

### Changed

- Updated dependencies.

## [1.0.0-rc5] - 2026-12-24

### Added

- **Company computers:** Six more policies. Administrators can switch off saved passwords, Telnet, FTP,
  outdated SSH encryption and accepting changed host keys, and limit how long the vault stays
  unlocked. The [deployment guide](docs/deployment.md#policies) lists them all.
- **Downloads:** Releases now come with a software bill of materials for each platform, so companies
  can check what is built in.
- **Files:** Page Up and Page Down move through the file list. Hold Shift with them, or with Home and End,
  to extend the selection.
- **Import:** Pick hosts with the keyboard: Tab to a host and press Space.

### Changed

- **SSH:** Komando no longer uses outdated encryption (SHA-1 and CBC) without asking. Some old switches and
  controllers support nothing newer. When you connect to one, Komando asks once and remembers your
  answer. To be asked again, use **Forget all** in Settings → Security & privacy.
- **Command history** is off for new installations, as it is saved in plain text. Switch it on in
  Settings → Terminal. If you already use Komando, your setting stays as it is.
- **License:** Companies of any size can now use Komando for their internal business operations for
  free, under the PolyForm Internal Use License 1.0.0. IT service providers and freelancers can
  use it to manage their customers' servers. Noncommercial use and sharing stay covered by
  the PolyForm Noncommercial License 1.0.0. Selling Komando, or using its code in a product you
  sell, is still not permitted.
- **Remote desktop:** Connecting to a host with several addresses no longer waits for one that doesn't
  answer before trying the next.
- **Saved passwords:** Komando now also offers your saved password at sudo prompts in Dutch, Norwegian,
  Slovak, Romanian, Finnish, Hungarian, Catalan and Vietnamese.
- **Settings:** Each setting's explanation covers all its choices, so rows no longer change size when you
  pick one.
- **Projects:** Deleting a project tells you how many of its hosts are deleted and how many stay in other
  projects.
- **Transfers:** On Linux and macOS, the button that copies a downloaded file's path is now called
  **Copy path**.

### Fixed

- **Keyboard:** Shortcuts work as soon as a window opens. Before, a window without a session ignored them
  until you clicked in it.
- **Keyboard:** What you type while Komando asks a question, such as "Delete host?", no longer reaches the
  terminal behind it.
- **Keyboard:** Escape closes a form opened on its Port forwards page, and files that finish connecting no
  longer take the keyboard from an open dialog.
- **Terminal:** After a connection drops inside tmux or an editor, the next shell no longer receives stray
  characters when you switch windows, and the whole screen scrolls again. Restarting a local shell
  no longer keeps mouse and paste settings from the program that was running.
- **Terminal:** Pasting several lines into a disconnected terminal no longer asks first and then drops
  the text.
- **Terminal:** On macOS, the search bar's tooltips name the Option key.
- **SSH:** Typing just as a connection ends no longer cuts off the last output or hides why it ended.
- **Remote desktop:** Quick connect and other dialogs show over a full-screen desktop.
- **Vault:** Closing a form that waits for your master password drops it. Before, unlocking the vault
  later could save another form you had open.
- **Data files:** If a settings or library file is a link, for example into a dotfiles folder, Komando
  saves to the linked file instead of replacing the link.
- **Files:** Files with very long names can be uploaded, downloaded and copied. This mostly affected
  names in Japanese, Chinese or Cyrillic. On Windows, a download whose full path is longer than 260
  characters no longer fails at the end.
- **Files:** Downloading a folder to Linux keeps names that differ only in case, such as `Makefile` and
  `makefile`.
- **Files:** Home and End go to the first and last file in a folder you have just opened, and Ctrl+Shift+E
  goes back to the terminal on hosts that have only Telnet.
- **Favorites:** Komando tells you when a favorite couldn't be saved.
- **Serial:** The port's speed in the title bar can be clicked.
- **Updates:** A failed check for updates says so, instead of saying an update didn't finish.
- **Command history:** New commands show in every window that has the host's history open.
- **Settings:** Switches and buttons on About and Local shells stay inside the page with wide fonts.

### Security

- **SSH:** Took over the security fix russh 0.66 made for host certificates. Komando already refused
  the certificates it is about, so earlier versions weren't affected.
- **SSH:** A server that shows a different host key in the middle of a connection is now disconnected. Before,
  Komando only checked the key when connecting. This is a low-risk issue fixed in russh 0.67.

## [1.0.0-rc4] - 2026-12-22

### Added

- **Backups:** Komando keeps a copy of your hosts and projects from each of the last seven days you
  used it. If the file is damaged, for example after a power cut, it goes back to the newest copy
  and tells you, instead of starting with an empty list.
- **Company computers:** Administrators can switch off updates, usage statistics and command history
  for everyone, with Group Policy on Windows or a file on Linux and macOS. The
  [deployment guide](docs/deployment.md) covers this, silent installs and network access.
- **Downloads:** Releases now carry a build attestation, so you can check that a file was built by
  GitHub from Komando's source.
- **Windows:** Komando Terminal now supports MSIX packaging for the Microsoft Store. The Store
  manages updates for these installations, and local shells run without administrator privileges.

### Changed

- **Windows:** The program's file properties now name its publisher, copyright and original file name.
- **Windows:** Update confirmations explain what Komando downloads and verifies, when it uses
  PowerShell and Windows Installer, and whether administrator approval is needed. Settings →
  About links to the release notes and manual downloads.
- **Windows:** The installer includes links to the project, support and updates.
- **Import:** Komando reads OpenSSH configurations and checks large host lists for duplicates faster.
- **Terminal output:** Komando takes in large amounts of output about three times as fast or
  better, with or without colors. Over SSH you now mostly wait for the server and the network.
- **Memory:** A session that has printed a lot takes far less memory: a full scrollback of 100,000
  lines took about 415 MB while output was running, and takes about 60 MB now. Narrowing a
  window with a full scrollback is quicker too.
- **SSH (Windows):** Output from a server on the same PC, such as a container, pauses less often.
- Updated dependencies.

### Security

- **Pasting:** Control characters are left out of what you paste. In some shells they could run a
  command at once, without the question about several lines and even with bracketed paste on.
- **Host keys:** A revoked key stays refused when `known_hosts` holds text in an old encoding. Such a
  file used to be ignored as a whole. If your OpenSSH `known_hosts` can't be read, the connection
  log now says so.
- **Opening files:** Double-clicking a remote script, such as `.sh`, `.pl` or `.rb`, shows it in its
  folder on Windows too, and more file types that can run something do the same.
- **Sudo password:** The hint now names the account whose password Enter sends, so you notice when
  the question comes from another server you went on to.
- **Signing in:** A question from the server now starts with which server asks, and can't be made to
  look like one of Komando's own.
- **Imported hosts:** A host whose address isn't one host name, such as one with a line break or a
  `*`, is left out of an import, and Komando doesn't connect to one. Trusting its key could have
  made Komando trust that key for every host.
- **Imported hosts:** Hosts imported into a project you already have no longer open that project's
  port forwards, unless the file says so.
- **Terminal here:** A folder name that could run as a command in PowerShell, `cmd.exe` or `csh` is
  no longer typed into those shells. Nor is anything typed while the terminal asks for a password.
- **Clipboard:** The question about a program writing to the clipboard shows hidden characters that
  would change the order of the text.
- **Untrusted servers:** A server can no longer fill the memory with an endless folder, command
  output, remote desktop clipboard or run of accents, nor open channels Komando didn't ask for or
  forwarded connections without a limit.

### Fixed

- **SSH:** A server that sends a lot right as you sign in no longer drops the connection.
- **Startup (Windows):** A data file that a virus scanner has open for a moment is read again, not
  treated as broken.
- **Import:** An SSH config that includes a folder of files, such as `Include config.d/*`, now also
  brings in files that are symbolic links, as dotfile managers make them.
- **Import:** A jump host with port 0 in a shared project now gets the default port, as hosts do.
- **Terminal:** Pasting text crafted with many nested paste markers no longer freezes the window.
- **Transfers:** The time left goes from seconds to "about 1 min left", and from minutes to
  "about 1 h left", without showing 60 seconds or 60 minutes first.
- **FTP:** Downloading a folder no longer follows links to other folders on any server, so a link
  back to a folder above it can't keep the download going without an end.
- **FTP:** A connection that drops right after signing in is reported as dropped, not as the
  server refusing binary transfers.
- **Import:** Komando no longer leaves hosts unchecked as duplicates when their port forwards
  or agent forwarding settings differ, or when the file explicitly disables the SSH agent
  for a host that uses it.

## [1.0.0-rc3] - 2026-12-17

### Added

- **Icons:** Logos of hardware, network and storage brands for hosts and projects, such as Dell,
  HP, Lenovo, Supermicro, Wacom, Cisco, Fortinet, Synology and VMware. Search for a brand, or
  for a kind like "hardware", "network" or "storage".

### Changed

- **Icon picker:** Below the suggestions, the picker now says how many icons there are and offers
  searches for hardware, network, storage, Linux and database icons.
- **Welcome tour:** Add or import hosts from the first step, or skip ahead to a local shell.
  The full tour in Settings → About includes guides to the minimap and remote desktops.
- **Command history:** Changing the filter takes you to the newest matching command.
- **Terminal settings:** Searching for a font takes less work on each keystroke, especially with
  many fonts installed.
- **Highlights:** The default set colors "exited" red again, such as a container's `Exited (137)`
  status. systemd's `active (exited)` stays green and `code=exited` stays plain.

### Fixed

- **Terminal:** The cursor no longer jumps back and forth on its line while a spinner runs, such as
  `npm install` in a Windows shell.
- **Quick connect:** Pasted destinations now match even with surrounding spaces or an explicit
  default port, such as `ops@web.lan:22`.
- **File browser:** Refreshing a folder no longer counts hidden or missing items as selected.
- **Reconnect:** Reconnecting a session that's still connected, or one you disconnected, now
  leaves "Disconnected at" and "Reconnected at" lines in the terminal, as reconnecting after a
  dropped connection already did.
- **Disconnect:** Disconnecting an SSH, Telnet, serial or FTP session now tags its "Disconnected"
  lines with the connection type, like the rest of its connection log.

## [1.0.0-rc2] - 2026-12-11

### Fixed

- **SSH output:** Floods of SSH output from a nearby server, on the same PC or local network,
  are about twice as fast again. Since 0.11.1 Komando kept the server's whole allowance of output
  on its way on such connections, which on a fast Windows PC stalled for a moment every few
  megabytes: 1,000,000 colored log lines from a server on the same PC took about 0.5 s instead
  of 0.25 s.
- **Updates:** A release candidate no longer offers itself as an update. Update messages show the full version, such as 1.0.0-rc2.
- **Vault and credentials:**
  - Remembering an SSH password when signing in while the vault was locked no longer overwrites a host's saved private key.
  - Remembering a remote desktop (RDP/VNC) password now verifies the host's address and port against the connection that signed in, both when the vault is unlocked and after unlocking it.
  - Concurrent first-time vault creations from two windows can no longer overwrite each other.
  - Saving a new FTP password in the Host form while the vault is locked now prompts to unlock the vault and resumes saving.
- **Sessions, SSH, Telnet, Serial, and Port Forwards:**
  - SSH shell writes now run alongside channel reads, so a full remote channel window no longer blocks remote shell exit, disconnect recovery, or tab close/reconnect.
  - SSH and Telnet no longer strand Close or Replace commands behind a blocked write, including Telnet negotiation, resize, and Break writes.
  - Closing an SSH session now cancels active and pending remote-forward connections, and port forward active-connection counts publish without out-of-order races.
  - Late output from a replaced SSH connection can no longer consume or clear the new connection's Startup Command `Wait for` match.
  - Multi-byte UTF-8 characters containing byte `0x9c` inside an OSC window title no longer end the control string early and trigger a Startup Command.
  - Serial paste pacing now keeps CRLF line endings together instead of pausing between CR and LF, and serial sessions wait for reader thread startup before reporting Connected.
  - FTP sign-in now prompts for a password if a server rejects the automatic anonymous password instead of retrying it in a loop.
- **SFTP, FTP, Files browser, and Transfers:**
  - FTP recursive deletion now requires positive confirmation from `LIST` before descending into a directory, preventing deletion from entering hidden symlinks that `MLSD` reports as directories.
  - Timed-out or broken FTP `PWD` commands now fail immediately instead of reusing a desynchronized control connection for the following listing.
  - Multi-byte UTF-8 continuations in FTP replies can no longer panic while formatting server error text.
  - Stalled SFTP downloads now mark their channel unhealthy on watchdog timeout so retries open a fresh channel, and a single unanswered read can no longer be extended indefinitely by unrelated channel traffic.
  - Multi-file Windows batch downloads now apply Mark of the Web (`Zone.Identifier`) before completing, matching single-file downloads.
  - Dropping special local files (such as named pipes/FIFOs) onto the Files browser is now rejected instead of hanging an upload.
  - Replacing a symlinked remote folder with a real folder no longer leaves a stale alias in the folder listing cache.
- **Remote Desktop (RDP/VNC):**
  - VNC now advertises extended desktop size support so server-initiated layout updates work as expected.
  - Releasing a shifted key after lifting Shift on VNC now releases the original pressed keysym instead of leaving the shifted key stuck.
  - RDP resizes requested before Display Control capabilities arrive are now retained and sent once ready, and stalled RDP display reactivations now time out instead of staying Connected indefinitely.
  - RDP wheel batching now splits large scroll deltas within the wire range so fast scrolling is not clipped, and scrolling over letterbox bars beside the remote desktop no longer scrolls the remote screen.
- **Terminal Search, OpenSSH Import, Project Sharing, and Command History:**
  - Incremental Scrollback Search now verifies kept rows when repeated output makes the scroll shift ambiguous, preventing stale or missing search results.
  - Terminal clicks, hover links, search highlights, selection auto-scroll, and IME positioning now use the same clamped display offset as grid rendering.
  - OpenSSH import now scopes conditional `Include` blocks to their enclosing `Host`/`Match` block, restores context after each included file, and honors `ClearAllForwardings yes`.
  - Sharing a project now preserves Telnet, FTP, RDP, and VNC host session settings (without credentials) instead of converting non-SSH hosts to SSH.
  - Clearing a host's command history or deleting all command history now clears open History panels across every window.

## [1.0.0-rc1] - 2026-12-10

### Changed

- The interface now uses your system's font instead of a bundled one, like other desktop apps:
  Segoe UI on Windows, SF Pro on macOS, and your desktop's default sans-serif font on Linux.
- Monospace text in the interface now uses Cascadia Mono, the terminal's default font, instead
  of JetBrains Mono. JetBrains Mono is no longer bundled, which makes the app smaller and its
  startup a little faster; it remains available as a terminal font when installed on the system.
- **Lower memory use and smoother performance across terminals, search, and remote desktops.**
  - Long Scrollbacks use far less memory once output pauses (typically cutting a full 100,000-line
    Scrollback by more than half), and widening a window or dragging the sidebar or Files divider
    no longer pauses to grow every Scrollback row.
  - The minimap paces its rebuilds during fast output floods and batches its drawing into one layer,
    keeping scrolling, resizing, and theme changes immediate while taking far less work off the UI
    thread.
  - Background sessions streaming output no longer drive full-rate window redraws while the active
    session is idle; the sidebar's activity ring now steps at a low rate and pauses when the sidebar
    is hidden or reduced motion is enabled.
  - Live Scrollback Search scans only newly arrived lines as output streams in instead of rescanning
    the entire Scrollback on every update.
  - Terminal highlight rules search with per-thread reusable caches and no per-row allocations.
  - Remote Desktop sessions (RDP and VNC) now draw in tiles, so small screen changes such as a
    blinking cursor or typed text copy and upload only the touched tiles instead of the entire
    screen.
- **Faster, leaner internal caches.**
  - Terminal views now share one highlight-rule cache on the UI thread (alongside the shared
    shaped-glyph cache) and promote generational hits without reallocating keys.
  - The minimap ages its line cache once per frame by swapping and reusing its hash table instead
    of reallocating mid-frame, and deduplicates repeated lines within a single paint.
  - The SFTP/FTP folder listing cache uses `FxHashMap`, trims in a single sorted pass instead of
    repeated linear scans, and skips alias pruning when no aliases exist.
  - Interface icons cache formatted Lucide SVG paths and short-circuit non-prefixed lookups;
    scaled raster artwork decodes from compressed PNG bytes on demand instead of keeping
    uncompressed RGBA copies in memory.

### Fixed

- Closing a Host's Files or FTP tab with × now closes the session instead of only disconnecting it, so
  the sidebar no longer counts it.
- The command rail's arrows to scroll to the top and back to the bottom are now visible.

### Security

- **Updater & Windows hardening:**
  - Komando now reads Windows proxy settings directly from the registry instead of spawning `reg`,
    locks down Windows DLL search directories at startup, resolves default Windows shell paths, and
    rejects malformed Windows shell program paths.
  - All-users MSI updates resolve the canonical file path from the locked installer handle before
    launching elevated Windows Installer, preventing directory-junction swaps during UAC prompts;
    portable updates re-verify SHA-256 right before replacing the executable.
  - Update downloads and release-page links are restricted to Komando's GitHub release paths, Linux
    and macOS update notifications now wait for signed releases, and `KOMANDO_PRETEND_VERSION` is
    restricted to debug builds.
- **File transfers & SFTP/FTP:**
  - Every file downloaded on Windows (including files in downloaded folders) now receives Mark of
    the Web, the Transfers panel's Open button applies the same executable-file safeguard as the File
    Browser (with an expanded dangerous-extension list), and Unix downloads no longer preserve remote
    execute bits or bidirectional control characters in filenames.
  - Folder uploads now skip symbolic links pointing outside the uploaded folder, and server-to-server
    copies clean up temporary staging folders reliably on cancellation or failure.
- **Importers, shared projects & highlighting:**
  - Shared project reviews now warn when a project enables SSH agent forwarding by default.
  - Importing SSH configs blocks UNC paths, `..` traversal, and recursive include-explosion bombs,
    and external configs can only include files inside their own folder.
  - Imported configs, shared projects, and highlight sets enforce file-size and rule-complexity
    limits, and imported startup commands reject Unicode bidirectional spoofing characters.
- **Vault, Remote Desktops & Terminal:**
  - Vault unlock now enforces safe upper bounds on Argon2id KDF parameters read from `vault.json`.
  - Shared Vault secrets on Remote Desktops are withdrawn from the remote clipboard when the 30-second
    local clipboard timer clears them, and incoming RDP/VNC clipboard payloads are size-capped.
  - Single-line pastes ending with a line break now trigger paste confirmation, OSC 52 clipboard
    previews flag carriage returns and hidden control characters beyond the preview window, OSC 8
    links reject control characters and whitespace and display a bottom-left destination preview on
    hover, and sudo password hints ignore concealed (SGR 8) or cursor-manipulated prompts.
  - Startup commands now pause when a full-screen application (alternate screen) is active, and
    `Wait for` skips 8-bit C1 escape controls cleanly.
  - SSH connections no longer offer pre-authentication `zlib` compression (and `Off` offers only
    `none`), warn when a `@cert-authority`-covered host presents an unsigned plain host key,
    reject nested SSH certificate-as-CA chains, handle arbitrary whitespace/wildcards/case and
    multi-host lines cleanly in `known_hosts`, and verify a POSIX shell before running remote SFTP
    `cp`/`mv`/`rm` commands (falling back to pure SFTP copy on Windows/non-POSIX servers).
  - SOCKS5 forwarding validates request headers and domain names, certificate trust entries match
    case-insensitively while rejecting whitespace, FTP recursive delete improves symlink detection,
    Windows `conpty.dll` loads strictly from the application directory, and the Unix single-instance
    socket enforces `0600` permissions.

## [0.11.1] - 2026-12-10

### Changed

- **Faster, steadier SSH over slow and spotty connections.**
  - Connecting races IPv6 and IPv4 addresses (Happy Eyeballs) instead of waiting out the full
    timeout on an unreachable address before trying the next one.
  - A connection that stalls while sending data (for example during an upload, paste or port
    forward on a dropped link) now gives up within the keepalive limit and reconnects instead of
    hanging until the operating system times out.
  - Rapid window and split-divider resizes are coalesced before notifying the remote shell, and
    queued keystroke bursts are sent together, avoiding redraw floods and extra packets on slow
    links.
  - Opening and pre-listing folders over SFTP now pipelines path resolution, attributes and
    directory reads together, saving a full round trip per folder.
  - SFTP transfer pacing now filters isolated jitter spikes and ignores tiny probes when tracking
    link delay, and both shell and SFTP pacing expire stale baseline delays after idle gaps or
    network handovers.
  - After a brief outage, the latency indicator recovers without letting the outage length skew
    the displayed round trip and probes again right away. Predictive echo caps its timeout after
    a stall and scales its redraw grace period on high-latency links.
- **Lower memory use with many open sessions.**
  - Terminal views now share one shaped-glyph cache instead of keeping a copy per session, and
    release their laid-out grid rows, snapshot, highlight and minimap caches while hidden in the
    background.
  - Hidden remote desktop sessions (RDP and VNC) drop their rendered GPU textures and duplicate
    frame copies until shown again; disconnected desktops drop the full-resolution frame once the
    blurred snapshot is ready, and VNC releases oversized pixel-conversion buffers after updates
    settle.
  - Files (SFTP) and FTP sessions cap scrollback and skip minimap and command-rail state on their
    connection log, cancel prefetching and trim cached folder listings while hidden or
    disconnected, and drop extra idle FTP control connections in the background.
  - Telnet sessions use a smaller read buffer and compact temporary buffers after bursts.
- **Leaner, faster data sent to remote hosts.**
  - Remote desktop views (RDP and VNC) deduplicate repeated pointer coordinates on scaled and
    HiDPI screens and skip redundant pointer messages on clicks.
  - RDP batches queued keyboard, mouse and wheel inputs into fewer FastPath PDUs and combines
    contiguous outbound response frames into single writes.
  - VNC coalesces queued pointer and clipboard updates and requests incremental framebuffer
    updates on demand instead of polling 30 times per second while idle.
  - Telnet coalesces queued keystrokes and rapid window resizes, and sends plain input without
    extra escaping allocations.
  - SFTP and FTP uploads overlap local folder scanning with remote target checks; SFTP also warms
    up its transfer channel in parallel and avoids a redundant permission round trip when
    replacing a file, and FTP creates uploaded folder levels in parallel.
- **Smaller app and installers on disk.**
  - Release binaries optimize for size (`opt-level = "s"`, full LTO, single codegen unit) while
    keeping terminal parsing, crypto, compression and remote desktop decoding at maximum speed.
  - Bundled fonts and Devicon brand artwork are deflate-compressed at build time and inflated on
    demand, and the About page embeds the 512 px icon instead of the 1024 px source, cutting
    ~4 MB of uncompressed data out of the executable.
  - Installers and archives use stronger compression across all platforms: LZX (`high`) for the
    Windows MSI, LZMA (`ULMO`) for the macOS disk image, and maximum gzip level for the Linux
    tarball.
- **Higher SSH output throughput.**
  - Terminal parsing now handles printable ASCII, simple SGR color sequences, line breaks, and
    common Latin, Cyrillic and CJK UTF-8 runs in one fused fast path with lazy row tail resets,
    up to 3x faster during heavy log output.
  - Scrollback growth no longer triggers row recycling while filling, and row recycling inlines
    bottom-row swaps with larger transient worker batches.
  - The SSH transport buffers TCP reads, decrypts incoming packets into a reusable zero-copy slab,
    batches buffered packets, avoids per-packet timer-wheel churn, and raises the channel queue to
    match the 8 MiB receive window.
- **Faster startup and smoother performance on slower PCs.**
  - Startup only decompresses and registers the 7 core UI and default terminal fonts; the 10 extra
    bundled fonts load lazily when selected or when opening the font picker.
  - Configuration, library, highlights, tabs, favorites, serial settings and remembered vault
    unlock preload on a helper thread in parallel with window/GPU initialization, while highlight
    rule regex compilation runs in the background so it never delays the first window frame.
  - Stale installer and export directory cleanups, initial serial-port probing, Windows
    notification hooks and Windows tray subclassing (when minimize-to-tray is off) are deferred
    past first paint, keeping delay-loaded DLLs (`comctl32.dll`, `setupapi.dll`) off startup.
  - Restoring many saved tabs opens them in small batches across frames so the window stays
    responsive, and sidebar rendering caches shell/serial snapshots and login-shell lookups instead
    of re-statting and cloning them on every frame.

### Security

- Updated dependencies.

## [0.11.0] - 2026-12-09

### Added

- **Copy files between servers.** In a split view showing two hosts' files, drag files or
  folders from one side to the other to copy them there, onto a folder or anywhere in its list.
  It works between any mix of SFTP and FTP, asks before replacing what is there, and shows its
  progress in Transfers, where it can be canceled and retried.
- The command rail has an arrow at its top that scrolls to the start of the output, beside the
  one at its bottom. After a clear, it stops at the clear; what the clear hid comes back only
  with **Restore scrollback**.
- **More than one window.** Open another with Ctrl+Shift+N (Cmd+N on macOS) or ☰ → **New
  window**. Every window shows the whole sidebar and every open session's tabs, and shows the
  sessions you pick there, with its own split view. Drag a tab or a host out of a window to move
  its session to another window, or to a new one where you let go; **Move to new window** in a
  tab's menu does the same. A session is shown in one window at a time: another window that has
  it selected offers **Show here** and **Go to window**. Closing a window ends none of its
  sessions. With **Restore tabs on start**, every window reopens where it was, showing what it
  showed.
- **Change master password** in Settings → Vault. It asks for the current master password
  and keeps every saved password and key. Other open Komando windows ask for the new password
  before they save to the vault again.

### Changed

- **Faster terminal output and rendering.**
  - Printing 1,000,000 colored log lines is up to **1.5× faster** end to end over SSH (~0.32 s →
    0.21–0.24 s) and **2.2× faster** in the parser on a full scrollback (~325 → 722 MB/s).
  - Terminal grid frame layout while scrolling is **41–43% faster** (1.7×), the minimap during
    heavy output is **29–38% faster**, and scrolling long logs is **28% faster**.
  - Idle SSH sessions use **256–512 KiB less memory** each, and port forwards and tunnels split
    packets **4× less** often.
- **Faster file transfers, remote desktops, and browsing.**
  - FTP/FTPS downloads coalesce disk writes (**up to 32× fewer** blocking writes on FTPS), and
    directory timestamp parsing is **7.6× faster**.
  - Low-color VNC decoding is **3.5× faster** for 16-bit (RGB565) and **8.7× faster** for 8-bit
    (BGR233), and full-screen/resize desktop updates skip cloning the previous frame.
  - Opening cached folders no longer copies the full listing, the Transfers drawer checks local
    files off the UI thread, and filtering Quick Connect, command history, and themes allocates
    far less.
- **Faster startup on Windows.** The first frame is drawn **15% sooner** (~194 → 164 ms), and
  the window no longer appears empty before it.
- Updated dependencies.

### Fixed

- Easier to read in the default light and dark themes. Hovering over rows, tabs and buttons is
  now visible, the selected sidebar row stands out more, and selected terminal text is easier
  to find with **Match theme** colors. In light mode, error and success text is darker.
  Everything drawn on a selection's green now stays legible: selected tabs, Quick Connect
  results, the Transfers filter, search options and the **Presenting** button.
  Keyboard focus shows on white and red buttons in dark mode. Progress bars show an empty track,
  and a folder you drag files over gets an outline.
- Spinners no longer show stray specks that turn with them.
- A host clicked while the vault is locked is selected in the sidebar while Komando asks for
  the master password.
- A remote desktop whose password is in the locked vault says it is waiting for the vault,
  instead of seeming to connect until the vault is unlocked or skipped.

### Removed

- A remote desktop's separate window, with its **Back to Komando** button. A remote desktop
  now moves to another Komando window like any other session.
- The soft silver glow around the window's edge. A thin outline still marks the window.

## [0.10.8] - 2026-12-07

### Added

- **Reconnect automatically.** When an SSH or Telnet session loses its connection, Komando
  connects again by itself, keeping the output: after 1 second, then waiting longer each time, up
  to 30 seconds, for up to 10 minutes. The terminal counts down to the next try, with
  **Reconnect now** and **Stop**. A session that was closed, whose shell exited, or that needs you
  (a password, a changed host key, a locked vault) isn't retried. Switch it off in
  **Settings → General**.
- When the server stops answering, the top of the terminal says "No reply from the server for
  N s" until it answers again.
- **SSH compression.** Connections to servers 30 ms or more away are now compressed, so output,
  folder listings and file transfers arrive sooner on slow links. Nearby servers stay
  uncompressed, which is faster there. Choose Off, Auto or On in **Settings → General**.
- **Faster file browsing.** A folder you opened before shows at once while it is listed again,
  and over SFTP the first subfolders of the folder you are in are listed ahead, so opening them
  is quick on slow links too. Folders Komando changes (uploads, new folders, renames, moves and
  deletions) are always listed afresh.
- **Files open without waiting for a second sign-in.** Opening a host's files while its SSH
  terminal is connected shows them at once, over the terminal's connection, while the files tab
  signs in on its own. It then carries on there, even if the terminal is closed.
- **Auto picture quality for remote desktops.** A remote desktop set to Auto picks High, Medium
  or Low each time it connects, from how quickly the computer answers: High nearby, lower on far
  or slow links. The quality button's tooltip and menu show what it picked. New remote desktops start at Auto; those you
  already have keep their quality.
- **Command rail shows where you are.** The commands whose output is on screen are bright, the
  ones scrolled out of view are dimmed. An arrow under the rail scrolls back to the bottom.

### Changed

- **Split view gives each side its own tabs.** Each side of a split view now has a row over it
  with its host's name, its tabs and its connection's buttons, so you can always tell which tabs
  belong where. In a wide window the rows sit in the title bar above their sides, so the terminals
  keep their full height. Choosing a tab changes only that side and keeps the split open. The side
  you're typing in has the brighter row.
- A dead SSH connection is noticed after 45 seconds of silence instead of two and a half
  minutes. A connection that drops now says why ("The server stopped answering.") rather than
  "Connection closed.".

### Fixed

- Closing a sign-in question (the vault's password, a host's password or key passphrase) no
  longer marks the session as failed with a red dot. It shows as stopped, like a session you
  closed, and Enter tries again.
- While dragging a host or project to reorder the sidebar, the blue line no longer jumps by
  2 pixels between the halves of two neighbouring rows.

### Removed

- **Rename session.** Sessions can no longer be given a name of their own. F2 in the sidebar
  now edits the host or project. Tabs saved with a name open as before, without it.

## [0.10.7] - 2026-12-07

### Added

- **Predictive echo.** On a slow connection, what you type in SSH and Telnet sessions shows at
  once, dimmed until the server echoes it back, as in VS Code's terminal. This covers characters,
  Backspace, Delete, the arrow keys and moving by word. It turns itself on when the echo takes
  30 ms or longer. Choose Off, Auto or Always in **Settings → Terminal input**. Password
  prompts, full-screen programs such as vim, and the first key of each line still wait for the
  server.

### Changed

- Plainer wording in several places. Messages and hints no longer mention internal file names
  or escape codes, and hints that only repeated the buttons next to them are gone.
- The welcome tour and the vault prompt no longer show a small label above their titles. The
  tour's last step lists its tips without boxes around them.
- On the connection route, "This PC" no longer shows a check mark, because it never changes.

### Fixed

- In a narrow window, the title bar's tabs no longer overlap the connection status and the
  buttons beside it. When there is too little room, the new tab button is hidden first. Ctrl+Shift+T
  still opens another tab.
- **File transfers** are safer:
  - Retrying a transfer after its Host's address, user or Jump Hosts were changed no longer
    sends it to the new server. Start it again there instead.
  - A replace, delete or move question that was open when the connection dropped closes, so it
    can't be answered on a later connection, and one still being looked into isn't asked then.
  - Uploading the same name from two tabs or windows at once no longer mixes up the two uploads.
    On FTP, a file that appears meanwhile is no longer replaced unless you chose to replace it.
  - A finished download never replaces a file that appeared in the folder meanwhile. It takes a
    free name instead.
  - A file in a downloaded folder that ends before its listed size fails the download instead of
    being saved short.
  - Copying on an SFTP server that allows only one channel per connection now copies through
    Komando instead of failing.
  - An FTP connection that stopped answering while being set up is no longer reused, and an FTP
    session no longer loses connections from its pool when an operation is canceled.
- A terminal no longer stops redrawing after a reconnect while the earlier connection was
  still signing in.
- Closing an SSH or Telnet session whose server stopped reading what you type (after a large
  paste, for example) ends the connection right away. Closing a serial session whose port is
  held back by flow control closes the port without sending what was still queued.
- **Windows:** Edits made in an administrator shell window and the main window no longer
  overwrite each other's Hosts and Projects. A window whose copy is out of date says so instead
  of saving.
- **Windows:** Komando reopens after installing a portable update.
- A remembered remote desktop password is no longer saved for a Host whose address changed
  while the vault was locked. Signing in to RDP with a different account keeps the previous
  account's password if saving the new account fails.
- Deleting a vault password while your Hosts couldn't be saved no longer stops a new password
  being saved for them. Hosts that still pointed at a deleted password get a new one when you
  save it.
- Restore tabs on start tries again at the next change when writing the open tabs fails, and
  turning it off or on no longer removes or replaces a tabs file saved by a newer Komando.
- Importing highlight rules no longer reports success when they couldn't be saved.
- Search in a terminal no longer shows an earlier, closed search's results.
- Changing the terminal's font weight redraws every row with it.

### Security

- Updated the JSON parser to fix two vulnerabilities in how it handles untrusted input.

## [0.10.6] - 2026-12-04

### Changed

- Closing several sessions at once from a sidebar row's **×** or a middle-click now asks first.
  Tick **Don't ask again** to skip the question; turn it back on in Settings → General → Ask
  before closing several sessions.
- The settings search field now sits in the Settings sidebar, under its heading.

### Fixed

- Disconnecting an SSH, Telnet, FTP or serial session with its tab's **×** shows the
  "Disconnected" line in the terminal again, with how to reconnect.
- **Resizing the window on Windows** is smoother:
  - With Energy Saver on, the window's content keeps up with the edge you drag instead of
    redrawing only about 30 times a second.
  - Terminals with a long Scrollback no longer stall the edge while they rewrap. They keep
    their width while you drag and rewrap once you let go.
  - Busy terminals no longer hold the edge still.
  - Large windows no longer reallocate graphics memory at every step.

## [0.10.5] - 2026-12-03

### Added

- **Search settings** from the field above the Settings page list, or press Ctrl+F (Cmd+F on
  macOS) on the Settings page. It searches setting names and their explanations on every page.
  Matches are grouped by page, and pages with no matches are dimmed. Click a result, or use the
  arrow keys and Enter, to go to that setting; its page scrolls to it and highlights it for a
  moment. Escape clears the search.
- **More sessions than fit in the title bar** are no longer cut off. The tabs first drop to their
  icons, then a **+N** button after them says how many are out of view, with a dot when one of
  them is connecting, failed or has new output. Click it to see every tab in a panel below the
  title bar; picking one shows it and closes the panel, and you can close tabs there without it
  closing. The shown session's tab always stays in view.

### Changed

- The host form's **Sessions** page is redesigned. The host's sessions are listed on the left
  and the one you pick shows its settings on the right, grouped into Connection and Security.
  **Add session** adds a terminal, files, Telnet, FTP or a remote desktop; each session's **…**
  menu makes it the one a click on the host opens, or removes it. The terminal and files link to
  the pages that hold their settings. The host form is larger to fit.

### Removed

- A host's menu in the sidebar no longer has **Set up RDP…** and **Set up VNC…**. Set up a
  remote desktop from the **+** in the host's tab bar, or with **Edit host…**.

### Fixed

- The remote desktop guide said VNC desktops connect through SSH by default. They connect
  directly unless **Through the host's SSH session** is on.

### Security

- A password or key copied from the vault is no longer handed to a remote desktop just because
  it got the keyboard, where its server could read it without anything being pasted. Click
  **Share copied password** (or key) in the desktop's toolbar to paste it there.
- Hosts imported from an SSH config or Tabby into a project you already have no longer run that
  project's startup commands, which the import's review didn't show and which can answer a
  password question. Turn on **Run the project's commands first** in a host's settings to run
  them.

## [0.10.4] - 2026-12-03

### Changed

- Settings are reorganized so each setting sits where you'd look for it. Your choices are kept.
  - A new **General** page, where Settings now opens, holds Restore tabs on start, the sidebar
    settings (including Show Bluetooth serial ports) and, on Windows, Minimize to tray. They
    were under Appearance.
  - **Mouse & clipboard** is now **Terminal input**. It also has keyboard selection and, on
    macOS, Option as Meta (from Terminal), and whether programs may copy to the clipboard (from
    Security).
  - **Command history** moved from Security to **Terminal**.
  - The **Vault** page now shows whether the vault is locked, with Lock now, Unlock or Set up,
    and when it locks by itself (from Security).
  - **Security** is now **Security & privacy**, with the SSH agent, trusted SSH host keys,
    trusted RDP certificates (from Remote desktop) and Share usage statistics (from About).
  - **Highlights** is now **Highlight rules**. **About** shows updates right under the version.
  - When there isn't room to list every page, the Settings page list scrolls.
- Clearer names in Settings. On Appearance, **App mode** and **Terminal mode** now come before
  the theme pickers they control. The RDP switch is now **RDP: resize the desktop to the
  window**, which says what it changes. **Paste as one line** now comes before **Ask before
  pasting several lines**, which it skips.
- Quick connect shows local shells and serial ports as cards side by side at its top, above
  the hosts. It is larger, and grows with the window.
- **Forget all** trusted RDP certificates now asks before forgetting them.
- Prompts to trust a server's host key now offer **Don't connect**, as certificate prompts do.
- In the file browser, **Copy as path** is now **Copy path**, and **Copy current path** is now
  **Copy folder path**.

### Fixed

- Less of Komando jumps around as things change:
  - A wrong master password, a wrong server or remote desktop password, or an error in a dialog
    no longer pushes the buttons down or moves the card. Errors now show beside the buttons.
  - Unlocking the vault no longer freezes the window while the password is checked; the
    button says **Unlocking…** meanwhile.
  - The welcome tour keeps one height on every step, and its buttons no longer spill over the
    step dots.
  - A failed connection through jump hosts no longer moves the title and hosts up, and the
    title now says it couldn't connect.
  - File browser notes such as "Path copied." float above the footer instead of pushing the
    files down, the column header stays for empty folders, and the path bar keeps its height
    while you type a path.
  - Transfers no longer change height as they finish, and their sizes, speeds and times left
    tick in place, as do the search count and a remote desktop's zoom.
  - The title bar's buttons stay in place when a split view opens or closes, and a remote
    desktop's buttons sit where a terminal's do.
  - Command history keeps its height while you filter it, Quick connect's hints no longer slide
    as you move through results, and **Hide all** in Settings → Vault and the update button in
    Settings → About no longer move what's around them.
- The Transfers panel no longer covers the sidebar's vault row.
- The right-click menu of a tab no longer shows F2 and Delete, which act on the sidebar instead.
- A dropped session's sidebar menu says **Reconnect**, as its tab does.
- In Quick connect, the selected row is highlighted more strongly than the one under the pointer.
- Buttons that can't be used look and behave the same everywhere, and are skipped by Tab.
- Dialog titles, footers and × buttons are drawn alike across Komando.

## [0.10.3] - 2026-12-03

### Added

- **Show Bluetooth serial ports** in Settings → Appearance lists Bluetooth serial ports, such
  as a console adapter reached over Bluetooth, under **Serial** in the sidebar. It is off by
  default; they still open by name from quick connect.

### Fixed

- On Windows, the "Standard Serial over Bluetooth link" ports of paired Bluetooth devices no
  longer show under **Serial** in the sidebar, where they stayed even with the device out of
  reach.

- A sidebar row with several sessions open now shows × on hover in place of its count, and
  middle-clicking it closes them, as it already did for a row with one session. You're asked
  first if any of them is still printing output.

## [0.10.2] - 2026-12-02

### Added

- **Resuming downloads**: retrying an SFTP or FTP download that was interrupted picks up from
  what was already saved instead of starting over, as long as the file on the server hasn't
  changed.
- Downloads that fail because the connection dropped or stalled are retried automatically, up
  to three times. **Transfers** counts down to the next attempt, and **Cancel** stops it.

### Changed

- Downloading many files at once is much faster over SFTP and FTP, most of all on distant
  servers, and each file keeps its own progress and result in **Transfers**.
- Folder downloads spend less time listing subfolders before they start.
- The **Files** tab opens sooner on distant servers.
- A slow download is no longer cut off while data is still arriving; one that has stopped is
  reported after a minute without data, and a **Files** tab notices a lost connection sooner.
- Large SFTP downloads use less memory when the server answers out of order.
- Sorting a folder of thousands of files in **Files** is about three times faster.
- The minimap keeps up with fast output with much less work on light themes.
- Updated dependencies.

### Fixed

- FTP downloads from servers that announce an address they can't be reached at (behind NAT),
  and FTPS downloads from servers that require the TLS session to be reused.
- An FTP or FTPS file received in full is no longer thrown away when the server never sends its
  final reply.
- Downloading files with the same name into one folder at the same time no longer risks one
  file replacing another.
- Connecting to a VNC desktop no longer asks the server for the whole screen twice.

## [0.10.1] - 2026-12-02

### Added

- **Telnet**, for switches, routers and other devices without SSH. Switch it on in **Edit host… →
  Sessions**, with its port if it isn't 23. It opens as a **Telnet** tab of the host, and you sign
  in at the device's own prompt. Komando sends the window size as you resize it, and the tab's
  right-click menu has **Send break** for console servers. Telnet connects directly, not through
  jump hosts, and is unencrypted.
- **FTP**, for NAS boxes, web hosting and devices without SSH. Switch it on in **Edit host… →
  Sessions** and it opens as an **FTP** tab of the host, in the same file browser as SFTP: upload,
  download, rename, copy, move and delete files and folders. Komando requires TLS (explicit FTPS)
  unless you switch **Require TLS** off for a server without it. A self-signed certificate is
  shown to you once, and remembered when you trust it. The FTP user and password are the host's
  own, saved in your vault or asked when connecting; `anonymous` needs no password. FTP connects
  directly, not through jump hosts.
- **Import** brings Telnet sessions over from MobaXterm and Telnet profiles from Tabby, and FTP
  sessions from MobaXterm.

### Changed

- Sorting a folder of thousands of files in Files is about three times faster.
- The minimap keeps up with fast output with much less work on light themes.
- Updated dependencies.

### Fixed

- Reconnecting or disconnecting while a connection was still signing in no longer lets the old
  attempt change the new one's status, questions or connection log.
- Remembering the password for a server that asks for a key and then a password replaced the
  saved key in your vault. Komando no longer offers to remember it after a saved key.
- A saved password was sent to questions such as "One-time password:", and a one-time code could
  be saved as the password.
- With an SSH agent set up, a host that only takes passwords stopped at "Authentication failed."
  after a rejected saved password, instead of asking for the password.
- A startup command that waits for text could be typed into a password prompt that came right
  after that text.
- A server that refuses to start a shell now ends the session and says so, instead of showing an
  empty terminal as connected.
- Two tabs trusting changed host keys at the same time could undo one of the changes.
- A local shell that exits at once no longer stays shown as connected, and its exit code is kept.
- Deleting a host left its Files tabs connected.
- After cables moved to other ports, clicking a serial port could show another cable's console.
- Replacing a folder on the server with a local folder that has unreadable parts is refused
  instead of losing what the server had there.
- A download could be reported complete when writing its end to the disk failed, and could
  replace a link of the same name that led nowhere.
- After a folder upload failed, later uploads in that tab could wait forever.
- A file operation that finished while another folder was loading showed the previous folder
  again.
- Clicking a host again while the vault unlock was open opened it twice, and reconnecting a
  remote desktop twice connected it twice.
- Restored tabs, and tabs waiting for the vault, opened session types their host no longer
  offers.

### Security

- Double-clicking a file the server calls a program, script, shortcut or installer (or one that
  is executable, on Linux and macOS) shows it in its folder instead of running it.
- **Terminal here** refuses a folder whose name holds control characters, which a server could
  use to type a command of its own into the terminal.
- On a server whose login shell is fish, a name ending in a backslash could make copying, moving
  or cleaning up after an upload act on another path.
- Entries of a server's folder listing whose names hold `/` are left out: deleting one could
  reach outside the folder.
- Passwords and keys copied from the vault are kept out of Windows Clipboard History and cloud
  clipboard sync, where the 30-second clearing didn't reach them.
- A key pressed after the vault's auto-lock time, but before it locked, kept the vault unlocked.
- A user name or password remembered while signing in or unlocking the vault is saved only if
  that place in the route still leads to the server it was typed for. Removing or reordering jump
  hosts meanwhile could save it for another server, which would be sent it next time.
- Host certificates that name no host are refused, as in OpenSSH 10.3, and an `@revoked` line
  holding a certificate revokes its key.
- Replacing a changed host key is one write, so Komando stopping halfway can't make the host look
  new. If Komando's list of trusted host keys can't be read, the connection stops instead of
  asking about the key as on a first connection.
- With agent forwarding, a server can list your agent's keys and sign with them, but no longer
  add, remove or lock keys in it.
- Hosts imported into an existing project that forwards the SSH agent don't forward it unless
  the imported file says so. Startup commands with control characters are left out of Tabby and
  MobaXterm imports too, as they are from Project Files.
- A program in a terminal can no longer make Komando hold its title thousands of times over,
  change the text of a clipboard question while it is shown, or add a command you never typed
  to Command History. The clipboard question shows control characters, and a paste or copy
  waiting for an answer is dropped when the session reconnects.

## [0.10.0] - 2026-12-02

### Added

- **Serial ports**, for a switch's or router's console cable. Plugged-in ports appear in a
  **Serial** section of the sidebar, and one click opens a terminal on the port. Komando
  remembers each cable's settings, even when Windows gives it another COM number. The first time,
  it uses 9600 baud, 8N1 and no flow control.
- PuTTY's serial settings in **Port settings…**: speed, data bits, parity, stop bits and flow
  control, what Enter and Backspace send, adding a CR to each LF, local echo and a pause after
  each pasted line. A port's right-click menu has **Send break** and **Speed**, which takes effect
  at once.
- **Save to sidebar…** keeps a port in the sidebar under a name you choose, dimmed while its cable
  is unplugged. When you plug the cable back in, its session reconnects by itself.
- Type a port such as `COM5` or `/dev/ttyS0` into quick connect to open one that isn't listed.

### Changed

- **Import** shows each app's own logo: Tabby's, MobaXterm's, and OpenSSH's for SSH config. The
  first-run tour shows Tabby's and MobaXterm's too.
- **Edit host… → Sessions** is one list: each session type has its icon and switch, and a remote
  desktop's settings fold out under it, with a summary (port, password, the way there) while
  folded. What a click on the host opens is now a dropdown at the top.
- The **+** beside a host's tabs lists the types the host offers first, then the ones to set up,
  and ends with **Edit sessions…**. **New terminal** shows its shortcut, Ctrl+Shift+T.
- A tab not opened yet is evenly padded, without the empty room for a ×, and its hover shows in
  full.
- **Set up RDP…** and **Set up VNC…** show only the desktop's settings, without a switch for it.
- **Minimize to tray** is off for new installs. Switch it on in **Settings → Appearance**.
- Themes are named for their colors: Komando Default is now **Graphite**, Sage Green **Sage**,
  Noctua **Walnut**, AstroVista **Dusk**, QraftHive 1.0 **Berry**, Gold? **Brass**, Mint Theme
  **Jade**, FL-Theme **Lagoon** and Salesforce **Cobalt**. Your chosen themes stay selected.

### Fixed

- Escape didn't close the host form when it was opened at its **Sessions** page from a menu.
- With **Background** set to **Blur (Mica)** or **Transparent** on Windows, the title bar was
  darker than the rest of the window.

### Removed

- The choice of a light or dark app icon in **Settings → Appearance**. Komando always uses its
  dark icon.
- The **+** on a host's row in the sidebar. Open another session with **+** beside the host's
  tabs, Ctrl+click on the host, or Ctrl+Shift+T.

## [0.9.11] - 2026-12-01

### Added

- **Tabs for each host's sessions.** The title bar shows the host you're on as tabs: Terminal,
  Files, RDP and VNC, plus any extra sessions such as "Terminal 2". A tab is there before its
  session is open, so switching between a host's terminal, files and desktop is one click. **+**
  opens another session or sets up a type the host doesn't have yet.
- **Files as a session of their own.** A host's files open in their own tab and connect on their
  own, without a shell, so servers that allow only SFTP work too. **Terminal here** in a file's
  or folder's right-click menu takes the host's terminal there.
- **Sessions settings per host.** **Edit host… → Sessions** switches the terminal, files, RDP
  and VNC on or off, and sets which a click on the host opens. A host can have only files, or
  only a remote desktop.

### Changed

- The sidebar lists each host once. Its extra sessions are tabs now, and a host with several
  sessions shows how many.
- Ctrl+Tab and Ctrl+Shift+Tab move between the shown host's tabs. Ctrl+Shift+E switches between
  its terminal and its files.
- A tab's × closes an extra session, and only disconnects the host's main one, keeping its
  output.
- The title bar shows a session's state by its signal bars alone, with a red ✕ once it is
  disconnected; hover them for the state and the address. Disconnect and Reconnect are icons
  that keep their places, and tabs keep their width, so nothing shifts as a session connects
  or drops.
- RDP and VNC appear on a host once they are set up. Before, both were offered in its menu
  until switched off.
- Komando's data files for hosts and open tabs have a new version. An older Komando opening them
  reads what it can and doesn't save over them.

### Fixed

- Renaming a local shell now renames its open sessions too.

### Removed

- The SFTP file browser beside the terminal, replaced by the Files tab.

## [0.9.10] - 2026-12-01

### Changed

- Dragging the minimap's slider or the scrollbar moves the view at one steady rate again, as it
  did before 0.9.9, so the slider always stays under the pointer. Use the scroll wheel for
  line-by-line scrolling.

### Removed

- The notice with the **Reconnect** button under a disconnected session, which could cover the
  last lines of output. The session's own output now ends with why it disconnected and a
  "Press Enter to reconnect" line (or "to retry" when it couldn't connect).

## [0.9.9] - 2026-12-01

### Changed

- Dragging the minimap's slider or the scrollbar slowly now scrolls a line at a time, even
  through a lot of output, instead of jumping several screens per pixel. Fast drags scroll as
  before, and the slider catches up with the pointer again.
- Usage statistics are off unless you switch them on. After the welcome tour, Komando asks once
  whether to share them, with the switch off; the tour itself no longer has the switch. If you
  already use Komando, your choice stays as it was, and you can change it in
  **Settings → About**.
- The master password popup is simpler. It no longer has the "Stay unlocked" switch: how long
  the vault stays unlocked is set only by **Settings → Security → Auto-lock**. If you had
  "Stay unlocked" switched off, auto-lock is now 5 minutes. The popup also leaves out the
  "signs in with a password or key" line when you open a host or remote desktop, the note under
  the password field, and the colored top edge.
- The usage statistics description now says that Aptabase works out an approximate location
  (country and region) from your IP address. A new [privacy page](docs/privacy.md) lists what
  Komando sends and keeps.
- The app uses American English throughout. For example, **Settings → Appearance → Behaviour**
  is now **Behavior**, and highlight rules talk about "color".
- The tray icon's menu says "Quit Komando" instead of "Exit", like the macOS menu.
- Empty lists and searches are worded the same way: "No matches" when a search finds nothing,
  and a hint about what to do next where one helps, such as when no sessions are open.
- The window's close button turns your theme's danger color on hover, instead of a fixed red.
- Updated dependencies.

## [0.9.8] - 2026-11-30

### Changed

- The app calls the machines you save "hosts" everywhere, including the start screen, the
  sidebar and the Tabby and MobaXterm import screens. A new first project is named "My hosts".
- Error messages are worded the same way throughout ("Couldn't …").
- Sorting a folder of thousands of files in Files is about three times faster.
- The minimap keeps up with fast output with much less work on light themes.
- Updated dependencies.

### Fixed

- The ☰ button's "Main menu" tooltip no longer covers the first item of the open menu.
- On Linux and macOS, keyboard shortcuts in RDP desktops reach the remote computer on the right
  key with keyboard layouts other than US. Before, Ctrl+Z on a German keyboard arrived as
  Ctrl+Y.
- On a busy Mac, widening a terminal with a long scrollback no longer waits needlessly before
  the new width is ready.

## [0.9.7] - 2026-11-30

### Added

- Every download includes `THIRD-PARTY-NOTICES.txt`, with the licenses of the open source
  libraries, fonts and artwork built into Komando. It is also attached to each release, for
  the portable Windows program.

### Changed

- Komando's settings, hosts, favorite folders, tabs and highlights files now record which
  version of their layout they use. If a later Komando saved one of them, this version reads
  what it can and leaves the file alone, asking you to update, instead of saving over it and
  losing what it doesn't know. 0.9.6 and earlier can't read the new highlights file: going back
  to one of them keeps it aside and starts with the bundled highlights.

### Fixed

- With Mica and "Show accent color on title bars and window borders" on, the title bar no
  longer shows a dark band in the theme's background color. It now matches the rest of the
  window, following the Transparency slider.
- On Linux and macOS, opening Komando while it's already running brings the open window
  forward. Before, a second copy started, and the two could save over each other's settings,
  hosts and open tabs.
- The log file stays near its 1 MB limit while Komando runs. Before, it was trimmed only at
  start, so a session left open for weeks could grow it without end.
- If the list of tabs to restore can't be read, Komando keeps the file aside and says where.
  Before, it was silently replaced.
- If replacing a file on a server fails and the original can't be put back, the error says
  what it was renamed to. Before, it was left under a hidden name with no mention.
- If updating the portable Windows version fails and the current version can't be put back,
  the error says which file to rename to start Komando again.

### Security

- On Windows, an in-app update's installer stays locked from its final check until Windows
  Installer is done with it. Before, another program could swap it in between, and the swapped
  file could run with administrator rights.
- Passwords typed at an SSH sign-in prompt are wiped from memory once used, including when
  they are saved to the vault.
- In-app updates are installed only with a valid signature from the Komando release key, which
  is kept off GitHub. Before, they were checked only against the checksum GitHub lists, so
  someone who took over the repository could have shipped their own installer. Each release
  download now comes with a `.minisig` signature you can check yourself (see Installing Komando).

## [0.9.6] - 2026-11-30

### Added

- In the file browser, hovering a link's icon says whether it's a linked folder, a linked file
  or a broken link.
- Settings → Appearance → Background can make the window plainly transparent, without blur,
  besides Mica's blur. The Transparency slider (formerly Blur intensity) sets how much shows
  through for both.

### Changed

- With Mica, a high Transparency lets more of the blurred desktop through than before.

### Fixed

- Dragging a project to reorder it no longer highlights the project under the pointer, which
  looked as if it would be dropped inside it. The line between projects shows where it goes.
- The notice under a disconnected session sits right under the last line of output and
  scrolls with it. In a scrolled terminal, such as after reconnecting, it could cover the
  output a few lines higher and stayed put while scrolling.
- On Windows with background blur on, the title bar no longer turns into a solid band of the
  accent color when "Show accent color on title bars and window borders" is switched on.

## [0.9.5] - 2026-11-30

### Changed

- The terminal font and font weight fields in Settings → Terminal save when you leave them,
  without pressing Enter, and a notification confirms the change.
- Importing from MobaXterm is no longer marked experimental.
- When an SSH session that was connected drops, the terminal shows the same notice as a failed
  connection, with a Reconnect button, in place of the "Press Enter to reconnect" line.
- Host and project forms, Settings and the icon picker are tidier, with fewer explanatory lines.

### Security

- On Windows, crash reports (`komando-crash-….dmp` in the logs folder) keep only what's
  needed to see where Komando crashed. Before, they could hold memory with unlocked
  passwords, private keys or terminal output, which then went along with a bug report.
- Updated dependencies.

## [0.9.4] - 2026-11-29

### Added

- A project's color can be any color: a hex field beside the presets shows the color picked
  and takes a code of your own, such as `#3B82F6`.

### Changed

- The Port Forwards page is tidier. Forwards sit together in one card, each with a line saying
  what it does, such as "Port 5432 on this computer reaches db:5432 from the host", in place
  of the paragraphs that explained every type.

### Fixed

- Clicking the ☰ button while its menu is open closes the menu instead of opening it again.
- The ☰ menu shows its shortcuts, such as Ctrl+Shift+B for the sidebar, as soon as it opens.
- A row's tooltip, such as a project's, no longer covers its right-click menu.
- The + and ⋯ buttons on a hovered sidebar row light up under the pointer. On a host without
  an open session they barely changed before.
- Reconnecting an SSH session no longer flashes "Disconnected: Session closed." before the
  new connection starts. The Reconnect button's tooltip now just says Reconnect.
- The minimap no longer jumps at the top while a command prints quickly, such as `apt
  upgrade`: new lines are added at the bottom.
- Colored blocks show on the minimap as they do on screen, so a progress bar at the bottom,
  such as apt's, is visible there.

## [0.9.3] - 2026-11-27

### Fixed

- The icons at the right of the sidebar line up: status dots, project chevrons and the New
  project button sit in one column.

### Security

- Remote desktops (RDP) check that the server holds the private key for its certificate.
  Before, someone on the network who had seen the server's certificate could present it,
  pass the trusted-certificate check and read or control the session.
- A server can no longer run Komando out of memory by starting a terminal control sequence
  (OSC) and never ending it. Sequences over 4 MB are dropped.
- Host keys marked `@revoked` in known_hosts are refused without asking, as OpenSSH does.
  This covers host certificates whose key or authority is revoked.
- Uploads over SFTP create their files only if they don't exist yet. On a shared server,
  another user could plant a link at an upload's temporary name and have the upload
  overwrite the file it pointed to.
- A shared project file can no longer hide a second Startup Command behind a line break or
  other control character that the import review doesn't show.
- On Windows, downloaded file names lose characters that reverse the text around them, so
  a program can't be named to look like a document.
- Updates are only downloaded when GitHub lists a SHA-256 checksum for them.
- Updated dependencies.

## [0.9.2] - 2026-11-27

### Changed

- On Windows, Komando opens about a quarter sooner: on a fast PC its first frame is drawn after
  about 175 ms instead of 237 ms. The graphics driver now starts loading in the background as
  soon as Komando starts, while Komando reads its settings, Hosts and Highlight Rules, and the
  list of installed fonts is read without waiting for a check for new fonts.
- The highlight rule editor fits without scrolling. The preview line wraps instead of being
  cut off, and the sample it's drawn from sits inside it with the match count. Match, Text,
  Fill and Style each get a labeled row, the help text is shorter, and Delete rule is shown
  in red.
- The rules in Settings → Highlights are quieter: regular expression and case-sensitive rules
  show small icons, and the move arrows and the fill button appear when you point at a rule.
- The terminal redraws faster while output scrolls by or a full-screen program such as `top`
  updates.
- Sessions signed in with a password take in fast output the same way as sessions signed in
  with a key.
- Colored output is read about 10–14% faster: text between color changes is handed to the
  terminal in one pass instead of three.
- Fast output into a full Scrollback is about a fifth faster: rows reused from the top of the
  Scrollback are cleared ahead on another thread instead of while the output is read. Over SSH,
  a million log lines now arrive about 10% sooner.
- Copy output is about a third faster, and holds up the session's output for that much less
  time: a full Scrollback of 100,000 lines now takes about 50 ms.
- On Windows, drawing the window no longer looks for PowerShell 7 on PATH each time: it is
  looked for once, and again when you restore the detected shells. This saves work on every
  frame while output scrolls by.
- A host's menu shows Shift+F2 beside Edit host and Shift+Delete beside Delete host. A dropped
  session's menu says "Close session", as a connected one's does.
- When a connection through jump hosts fails, its page offers Reconnect and Edit host, named
  and drawn like the notice under a failed direct connection.
- Errors in the highlight rule, highlight set and local shell forms look like those in the
  host form, and go away once you type. So does "Wrong master password" when you unlock the
  vault.
- Notes in the corner of the window stay up longer when they are long, such as an error and
  its cause, and screen readers read them out. Error notes all read "Could not …: reason".
- The remove and reorder buttons for jump hosts, port forwards and startup commands have
  tooltips, and an arrow that can't move a command any further shows as unavailable.
- The command history's "Copy as file" is now "Copy as .txt", as in the terminal's menu, and
  copying a long command names only its start in the note.
- The update download in Settings → About shows the same progress bar as transfers, and
  "Checking…" no longer looks like a button you can click.
- The welcome tour's step dots are easier to click.
- The SFTP button above a session can be reached with Tab, and the search bar's buttons are
  named for screen readers.

### Fixed

- New folder in a folder you can't write to now says why, as Upload does, instead of doing
  nothing.
- Signing in to a remote desktop with the user name left empty now says "Enter a user name."
  instead of doing nothing.
- Upload errors in the file browser are worded like its other errors, and its notices' close
  button has a tooltip.

- Signing in to a server that offers keyboard-interactive sign-in but asks nothing (as
  OpenSSH does without PAM) now goes on to the password instead of failing.
- A copy on the server that fails partway, for example on a folder you can't read, no longer
  leaves a half-finished copy behind, so trying again isn't refused as "already exists".
  Copies on servers without a shell no longer stop at a symlink that points nowhere.
- A port forward now fails with "already in use" when another program listens on the same
  port on `::1`, instead of showing as open while some programs reach that other program.
- Importing a host with `ForwardAgent no` (or Tabby's agent forwarding off) into a project
  that forwards the agent keeps forwarding off for that host. A project opened from a shared
  project file keeps its agent forwarding setting.
- The scrollbar and minimap no longer misplace the view, or crash, when a program scrolls
  part of the screen while you are scrolled up.
- A favorite folder saved both for all hosts and for one host shows once on that host.
- Host certificate and SSH config `Include` patterns with `*` now match names that contain a
  `*` themselves.

## [0.9.1] - 2026-11-26

### Added

- The terminal font setting suggests the fonts installed on your computer as you type, each
  shown in its own face. Click one, or pick it with the arrow keys and Enter or Tab.

- Highlight rules can fill behind what they match, like a highlighter pen. Switch the fill on
  for a rule in its editor, or with the highlighter button beside it in Settings → Highlights.
  By default the fill is a tint of the rule's text color, quiet on dark and light terminals,
  with the text kept readable on it; you can choose a color of your own instead, and text that
  wouldn't read on it turns black or white. Switching the fill off keeps the color you chose.

- When a session can't connect, a notice right under the error says what happened and where,
  such as "SSH connection timed out" and "Could not connect to 10.30.1.11:22", and offers
  Reconnect and Edit host. The session's dot in the sidebar turns into a red ring; hover over it
  to see why it failed.

### Changed

- A host's open sessions are listed under it in the sidebar as compact rows, one per line,
  joined to the host by tree lines. Each row has an icon for what the session is and a name
  such as "Session 2", "Display 1" or the title the shell set, and the rows stay in the order
  you opened them. The session you're looking at is highlighted like a selected host, a row's
  × shows when you point at it, and its tooltip says F2 renames it.
- Status dots in the sidebar line up in one column, whether or not a host has sessions to
  fold away.
- The title bar names a session the same way its row in the sidebar does: the host, then
  "Session 2", then the address. Disconnect is labeled; Reconnect is a quiet icon while the
  session is connected, since it ends the connection first, and a labeled button once it has
  dropped. Remote desktops have Reconnect too, and show the same signal bars as terminals.
- A remote desktop fitted to the window sits just under its toolbar with a small margin,
  rounded corners and a soft shadow, instead of between dark bands. In dark themes the pane
  matches a terminal's; in light themes the picture sits on a soft gray.
- The remote desktop toolbar says "Quality: High" rather than just "High", and a Control /
  View only switch shows which one is on.
- The green for connected sessions is brighter in light themes, and the selected row in the
  sidebar stands out more.
- In light terminals, highlighted words keep their color: information is blue rather than
  slate, and warnings amber rather than olive.
- Keyboard shortcuts look the same everywhere: one small chip with a segment per key.
- × on a session always closes it. Disconnect, which keeps the output, is in the title bar and
  the session's menu.
- The minimap stays empty until there is output to scroll back through.
- The lines joining a host's sessions to it are easier to see in light themes.

### Fixed

- The VNC and RDP label in a remote desktop's toolbar was unreadable in some light themes.
- The remote desktop toolbar's buttons were orange in the default light theme.
- A remote desktop had two buttons for opening it in its own window; the one in its toolbar
  remains.
- "Timed out connecting to" messages no longer end in a full stop that read like part of the
  address.

### Removed

- The "Keep sessions after disconnecting" setting: × now always closes a session.

## [0.9.0] - 2026-11-25

### Added

- Sign in with keys from your SSH agent: `ssh-agent`, Pageant, the Windows OpenSSH agent,
  1Password, Bitwarden, KeePassXC, Secretive or a hardware key. Komando uses the agent
  automatically, after a key saved for the host and before asking for a password; a saved
  password still goes first. In a host's Sign-in settings you can offer only one of the agent's
  keys, for servers that turn you away after a few, or not use the agent at all. Settings →
  Security says where the agent is, if it isn't the usual one.
- Agent forwarding, so `git` and `ssh` on a server can use your agent's keys. It is off unless
  you switch it on for a project or a host, and it never goes to jump hosts.
- Importing from `~/.ssh/config` takes `ForwardAgent yes` and `IdentityAgent none`, and
  importing from Tabby takes agent forwarding.
- Settings → About links to Komando's source code on GitHub.
- Host certificates: a host covered by an `@cert-authority` line in `~/.ssh/known_hosts` or
  Komando's own known hosts file is trusted when it presents a valid certificate from that
  authority, without the first-connection question. A certificate that has expired, names
  another host or comes from another authority is refused, with the reason.

### Changed

- Copying, moving and deleting in the file browser now run in Transfers, where you can see how
  many items are done and cancel. If something with the same name is already in the destination
  of a copy or move, you're asked whether to replace it or keep both, as with uploads.
- Closing a host or project form with unsaved changes now asks whether to discard them.
- The Import page in Settings is easier to read: each source has a short description, the hosts
  to pick sit in one list, and the review shows each host's settings in a tidy column with what
  stays behind marked.
- On Windows, closing Komando's window into the notification area now disconnects all
  sessions; their output stays so you can reconnect when you're back. Minimizing still keeps
  them running. Turn this off in Settings → Appearance under "Disconnect when closed to tray".
- "Close all" in a host's menu closes all of its sessions at once, connected or not, instead of
  first offering "Disconnect all" and leaving them to be closed afterwards.

### Fixed

- A host with ten or more sessions open shows its session count on one line in the sidebar.
- On Linux, Komando gives memory back after you close sessions with long output or resize the
  window. Closing five sessions full of logs used to leave Komando about 280 MB larger than
  before they opened, and resizing a window with a full Scrollback a few times could triple
  its memory.
- Reconnecting a session after the vault locked now asks for the master password, instead of
  signing in without the saved password or key.
- If Komando can't read your hosts file when it starts and can't move it aside, it now keeps a
  copy of it, or, if that fails too, doesn't save hosts and projects until you restart, instead
  of replacing the file with an empty one.
- If your highlights file can't be read, it is now kept as `highlights.json.broken-<date>` and
  you're told so, instead of your highlight rules being lost the next time highlights are saved.
- If your settings or favorite folders can't be read, the file is now kept as
  `….broken-<date>` and you're told so, instead of being replaced by the defaults moments
  later. Settings recovered this way skip the welcome tour and start with the anonymous daily
  ping off, as you may have switched it off.
- A damaged character in a host's command history no longer hides or deletes the whole
  history; only the damaged line is skipped.
- Typing commands on a host with long prompts no longer makes the terminal stutter once its
  command history is large. Such hosts now keep fewer than 10,000 commands.
- Startup commands now also stop at password questions in other languages, such as
  `[sudo] Passwort für ana:`, so a command is never typed into a password prompt.
- A copy between folders on a server that fails partway, on servers where Komando can't run
  `cp`, no longer leaves a half-written file that looks like a complete copy.
- A VNC remote desktop whose server accepts the connection but never answers now stops after
  30 seconds with a message, instead of showing "Connecting" forever.
- An SSH server that stops answering while you sign in, or before the shell opens, now ends the
  attempt with a message instead of leaving it waiting forever. Time you spend typing a password
  or approving a key in your SSH agent doesn't count.
- On Linux and macOS, copying output or command history as a file no longer replaces what's on
  your clipboard when the file couldn't be created.

### Security

- Programs on a server can no longer put text on your clipboard without asking. The first time
  one tries, for example tmux or vim copying over SSH, Komando shows what it wants to copy and
  asks: allow once, always for this host, or never. Set the default in Settings → Security
  and change a host's choice in its terminal settings. Programs in local shells copy as before.
- On Linux and macOS, Komando's saved data (hosts, the vault, known hosts, command history, logs
  and settings) can now be read only by you, not by other users of the computer. Files saved by
  an earlier version are locked down the next time Komando writes them.

## [0.8.8] - 2026-11-23

### Added

- Quick connect marks hosts and shells that are already open with a "Switch to tab" badge.
  Picking one takes you to its open session; Ctrl+Enter still opens a new one.
- When an SSH session reconnects, the terminal keeps two lines where it happened: when it
  disconnected and why, and when it reconnected.

### Changed

- Session cards in the sidebar are wider, so they wrap onto a second line sooner instead of
  squeezing many narrow cards onto one line. A card no longer stretches across the whole
  sidebar when there are only one or two.

## [0.8.7] - 2026-11-23

### Changed

- Session cards in the sidebar are taller with larger icons and text, and each card has a
  visible outline so its edges stand out from the sidebar. The session you're on is ringed
  in the host's color, and the cards fit more to a line as the sidebar widens.
- Session cards always fill the sidebar's width: each line's cards stretch to share it, and
  the cards are spread evenly over the lines.

## [0.8.6] - 2026-11-23

### Added

- Running transfers show their speed and about how long is left, or that they have stalled.

### Changed

- The Transfers panel works from the keyboard: it takes focus when it opens, Tab reaches its
  filters and buttons, and Escape closes it and returns to where you were. Screen readers
  announce each transfer and its progress.
- Transfer progress bars move smoothly between updates, and a transfer whose size isn't known
  yet shows a moving bar instead of a fixed one.
- In full screen, a remote desktop shows a clear "Toolbar" tab at the top instead of a faint
  gray line, and pointing at the tab opens the toolbar.
- The SFTP file browser works from the keyboard: Tab reaches every button, the path and the
  column headers, and comes back to the file list, where the row you're on is outlined.
  Shift+F10 or the Menu key opens a file's menu. In Favorites, F2 renames, Delete removes and
  Alt+Up or Alt+Down moves a favorite. Screen readers announce each file and its details,
  the selection, and messages as they appear.
- Closing a menu returns the keyboard to where it was before the menu opened.
- When an SSH connection times out, its signal bars dim and a small red ✕ appears beside
  them, so a connection that never answered is easy to tell from one that was closed.
- A host's open sessions show as compact cards under it in the sidebar instead of a row
  each. The session you're on is raised, terminals show their number and remote desktops
  their protocol, and the full title is in the tooltip. A card only shows a status mark
  when it's connecting, dropped or has new output, and the host keeps one status dot for
  all of them.

### Fixed

- Clicking the star in the SFTP file browser now closes Favorites when they are open,
  instead of opening them again.

## [0.8.5] - 2026-11-18

### Changed

- Themes only change colors. Every theme uses the same corner rounding and flat surfaces
  as Komando Default. The interface uses Geist, and without a terminal font set in
  Settings the terminal uses Cascadia Mono.
- The SFTP file browser is a panel of its own beside the terminal instead of a card on top
  of it. Drag the gap between them to resize it.

## [0.8.4] - 2026-11-18

### Changed

- Updated the `dirs` library to 6.0 and the `rand` library to 0.10.

### Fixed

- When a change to your shells in Settings can't be saved, Komando now shows the shells as
  they are saved instead of a change that would be lost on restart, and the shell form stays
  open with what you typed.
- The daily usage ping is sent once a day even when Komando can't write to its data folder.
- An update download stops as soon as it is larger than the release lists, instead of filling
  the disk.
- Passwords saved in the vault from two Komando windows at once, such as the main window and
  an administrator shell window, are all kept. Before, the later save could drop the other.
- A damaged line in the list of trusted remote desktop certificates no longer makes a changed
  certificate look like a first connection, and trusting a certificate no longer erases the
  others.
- Moving a host into a project whose port forwards use the same port as the host's own is
  refused with an explanation, instead of leaving the host with two forwards on one port.
- When two remote port forwards of a session use the same port, the one that opened keeps
  working, and the other says why it didn't open.
- Copying terminal text that ends where a wide character, such as an emoji or a CJK
  character, moved to the next line copies that character, instead of one from the line
  above. On the first line of the scrollback this crashed Komando.
- Importing an SSH config whose `Include`s loop back to a file that includes them no longer
  freezes Komando. Such an `Include` is left out with a note, as `ssh` refuses it too, and so
  is an `Include` of something that isn't a file.
- Imported SSH config hosts whose `HostName` is empty keep their name as their address,
  and the empty `HostName` is listed as left out, instead of being added with no address.
- Hovering over output with a long run of closing brackets after a web address no longer
  makes the terminal stutter.

## [0.8.3] - 2026-11-18

## [0.8.2] - 2026-11-18

### Added

- Drag the divider of a split view to give one session more room than the other.
  Double-click it to go back to halves.
- Sessions in a split view show a link icon in the sidebar, even while you look at another
  host. Hover over it to see which session is on the other side.
- Close split view from a session's right-click menu in the sidebar, or from the terminal's
  right-click menu.

### Changed

- The minimap is hidden in split view, so both sessions get more room for output. Turn it back on in
  Settings → Terminal → Minimap in split view.
- Updating asks first, and says that Komando will close and how many open sessions close
  with it.
- The progress ring around the update button fills smoothly while the update downloads.

### Fixed

- Search results in the terminal (Ctrl+Shift+F) no longer wash out colored text. The current
  match has a solid highlight with text drawn in a color that stays readable on it, and the
  other matches have a lighter tint with an outline.

## [0.8.1] - 2026-11-17

### Changed

- The main and context menus are easier to scan. Labels line up, and familiar icons stand out
  on actions like Quick connect, Settings, Copy, Paste, and Delete.
- Terminal panes have a higher-contrast outline so their edges are easier to see.

### Fixed

- “Show hidden files” in the SFTP menu shows a checkmark when enabled.
- The silver frame disappears when the window is maximized and follows the rounded corners on Windows.

## [0.8.0] - 2026-11-17

### Added

- RDP and VNC desktops share plain text with this computer's clipboard. Turn it off for
  a desktop from its toolbar under Keys → Share text with this PC. View only pauses
  clipboard sharing.
- Port forwarding. A host or project form's new Port forwards page sets Local forwards (a port
  on this computer reaches an address from the server's side), Remote forwards (a port on the
  server reaches an address from this computer's side) and SOCKS proxies. They open while the
  host's SSH session is connected. A project's forwards open for each of its hosts, unless a
  host turns them off.
- The top bar shows a connected session's port forwards: whether each is listening, how many
  connections it carries and why one failed. Click a local forward or SOCKS proxy to copy its
  address.
- Forwards listen only on this computer (for a Remote forward, only on the server) unless you
  open one to the network.
- Shared project files carry port forwards, and Settings → Import brings Tabby's forwarded
  ports over instead of leaving them behind.
- Settings → Import → SSH config brings over the hosts in `~/.ssh/config` and the files it
  includes. Each comes with its address, port and user, ProxyJump as jump hosts, and
  LocalForward, RemoteForward and DynamicForward as port forwards, as `ssh` would use them,
  `Host *` defaults and Match blocks on the host's name included. Keys (a jump host's too),
  ProxyCommand, agent forwarding and Match blocks on anything else stay in the file, and the
  review lists them per host.
- The import review lists the port forwards each host brings over.

### Changed

- A thin silver frame with a soft glow surrounds the window and adapts to the app theme,
  replacing the project-colored stripe above sessions.
- While an SSH session connects and for its first five seconds, the connection bars play a
  searching animation instead of showing a reading. Quick checks during that time settle on
  the connection's real latency, so the bars no longer start low and creep up over the
  first minute.
- The connection tooltip says when it is connecting, measuring or waiting for a reply,
  instead of showing "— ms" or an outdated time.

### Fixed

- With "Keep sessions after disconnecting" on, closing a connected remote desktop with its ×,
  Close session in its menu or Delete in the sidebar closes it, instead of only disconnecting
  it and leaving it in the sidebar. Remote desktops aren't kept after disconnecting.

## [0.7.9] - 2026-11-17

### Changed

- The SSH connection tooltip shows only the target's round-trip time in milliseconds.

### Fixed

- The minimap shows highlights across the full width of terminal output, so errors later
  on a line remain visible even when an earlier log prefix says INFO.

## [0.7.8] - 2026-11-17

### Added

- The top bar shows four connection-quality bars for SSH sessions, with smoothed latency,
  measurement age and Jump Host round trips on hover. Checks run every 5 seconds while the
  window is active and every 30 seconds in the background; overdue replies turn the bars
  amber, then red, without shortening the SSH disconnect timeout.
- macOS: a menu bar with About, Settings, Hide and Quit, and the usual Cmd shortcuts beside the
  Ctrl+Shift ones: Cmd+C and Cmd+V copy and paste in the terminal, Cmd+F searches, Cmd+T and
  Cmd+W open and close a session, Cmd+, opens Settings, Cmd+Q quits, Cmd+H hides and Cmd+M
  minimizes. Double-clicking the title bar zooms the window.
- macOS: Settings → Terminal → Use Option as Meta key, for Option+B and Option+F word moves in
  the shell.

### Changed

- Expand sidebar on hover feels like Zen Browser's compact mode: the sidebar opens as soon
  as the pointer reaches the window's left edge and springs in, then slides back 150 ms
  after the pointer leaves it. On Windows, moving past the window's left edge keeps it open
  until the pointer is 200 px beyond it.
- On Linux and macOS, the update prompt says how to install the new version: unpack the Linux
  tarball and run its install.sh, or drag Komando into Applications from the macOS disk image.
- SFTP keeps a file's permissions on Linux and macOS: a downloaded script stays executable and
  a private file stays private, and an uploaded file gets the permissions it has on your
  computer.
- On Linux and macOS, downloaded files keep the names the server gave them, such as `a:b` or
  `CON`. Only Windows renames those.
- On Linux and macOS, settings and menu items that only work on Windows are no longer shown:
  background blur, minimize to the notification area, Run as administrator for local shells,
  and the remote desktop options that take the Windows key, media keys and volume keys from
  this computer. The one-off Send → Windows key item stays.
- On Linux and macOS, examples and hints show paths and shells from those systems instead of
  Windows ones, and Stay unlocked no longer says it lasts across restarts.
- The Linux menu entry lists Komando under System only, as the desktop entry rules ask.
- macOS: the download now says it needs macOS 12 or later, which its graphics already required.
- macOS: Komando quits when its window closes, as on Windows and Linux, instead of staying in
  the Dock with sessions still connected and no window to show them.
- macOS: in a remote desktop, Cmd is sent as Ctrl, so Cmd+C and Cmd+V copy and paste on the
  remote computer. Option types the symbols it gives on your keyboard (`@`, `|`, `€`) there,
  and stays Alt for letters.

### Fixed

- On Linux and macOS, Komando offers an update only once that system's own download is on the
  release page. Before, a Windows file was enough, so the prompt could appear before the Linux
  tarball or macOS disk image was ready.
- The sidebar update button on Linux and macOS says it opens the release page, rather than that
  it will update and restart.
- On Linux and macOS, "Copy output as .txt file" no longer starts the file with an invisible
  byte order mark, and keeps the file in your own cache folder where only you can read it,
  instead of the temp folder every user shares.
- On Linux and macOS, a local shell still opens when `$SHELL` is empty or names a program that
  doesn't exist: Komando starts bash, or `/bin/sh` where there is no bash.
- On Linux, the app menu entry starts Komando when your home folder's path has a space in it.
- macOS: the window's own close, minimize and zoom buttons no longer sit on top of the ☰ menu,
  and Komando no longer draws a second, Windows-style set of them at the top right.
- macOS: Option no longer sends an escape followed by a stray character in the terminal. It
  types the character your keyboard gives it, such as `@` or `|` on European layouts.
- macOS: local shells start in your region's UTF-8 locale when Komando is opened from Finder or
  the Dock, so accented file names and text show correctly. With no `$SHELL`, zsh is started.
- macOS: Komando explains why it asks to reach your local network or to use your Downloads,
  Documents and Desktop folders.

## [0.7.7] - 2026-11-17

### Added

- SSH sign-in works with servers that ask their own questions (keyboard-interactive), such
  as switches and firewalls that check passwords through RADIUS or TACACS+, and servers that
  ask for a one-time code after the password. A plain password question still uses the saved
  password and offers "Remember"; any other question is shown as the server words it.
- A server that takes no password now says which sign-in methods it does take, instead of
  asking for a password it will always reject.

### Fixed

- SSH now connects to Cisco switches and other network gear that only offers older key
  exchanges (NIST-curve ECDH, or Diffie-Hellman group 14, group exchange or group 1 with
  SHA-1), HMAC-SHA1, or AES-CBC ciphers. Komando still prefers modern algorithms whenever the server has them.
- The prompt of a Cisco switch (and other gear that starts with empty lines) now appears at
  the top of the terminal instead of below a gap.
- A long reason for a disconnect, such as a failed key exchange, now wraps inside the
  terminal instead of running off both edges.
- Moving between buttons and other controls with Tab no longer makes them shift slightly,
  for example on Cancel and Continue in the password prompt.

## [0.7.6] - 2026-11-17

### Added

- Hovering a sidebar row with one session turns its status dot into ×, which closes the
  session. A middle-click on a session's row in the sidebar closes it too. Choose which of
  these work in Settings → Appearance → Close from the sidebar.

### Changed

- Rename session… starts with the session's current name filled in, ready to edit.

### Fixed

- When an SSH session disconnects after you signed in, the terminal now says so below the
  last prompt, with "Press Enter to reconnect", and the cursor goes away. A full-screen
  program that was open, such as an editor, no longer stays on screen.
- With background blur on, a dark terminal in light mode (Terminal: Always dark) or a light
  terminal in dark mode no longer looks washed-out gray. It stays solid instead of letting
  the backdrop through.
- Ctrl+Tab no longer gets stuck on a remote desktop that is open in its own window.
- Closing the active session no longer leaves the main window empty when the host's other
  session is a remote desktop in its own window. Opening a host in split view no longer puts
  that desktop's placeholder beside your terminal.
- Disconnect in a remote desktop's own window keeps the desktop so you can reconnect it, as
  in the main window, instead of closing it.
- Pasting text that uses only carriage returns as line breaks now asks first when
  Confirm multi-line paste is on, like any other multi-line paste.
- Pasting into the terminal search bar uses the first line with text, so a copied selection
  that starts with a blank line no longer pastes nothing.
- Moving several files in the file browser says how many moved before one failed.
- Opening a socket, pipe, device or broken link in the file browser says it can't be
  downloaded, instead of doing nothing.
- If `settings.toml` can't be read, Komando keeps it as `settings.toml.broken-…` instead of
  replacing it with defaults the next time a setting changes.
- Import from MobaXterm uses the settings file that lists sessions when MobaXterm left an
  empty one in Documents.
- Settings → Mouse & clipboard no longer shows Copy colors and styles on macOS and Linux,
  where it had no effect. Copying there puts plain text on the clipboard, as before.
- If Keep sessions after disconnecting or Minimize to tray can't be saved, Komando now says
  so, as it does for other settings.

## [0.7.5] - 2026-11-17

### Added

- A Disconnect button next to Reconnect in the title bar ends the connection and keeps the
  session's output, so you can reconnect later. Remote desktops have it too.
- Settings → Appearance → Behavior → Keep sessions after disconnecting brings back the old
  two-step ×: the first click disconnects, the second removes the session.

### Changed

- Settings → Vault groups saved passwords and keys by project, matching the project and
  host order in the sidebar. Other saved items appear below the projects.
- The × on a session (and Delete or Ctrl+Shift+W) now closes it in one click instead of
  disconnecting it first. A session whose command is still printing output still asks before
  closing. Disconnect is in the session's menu and the title bar.

### Fixed

- The sidebar no longer jumps back to the top when a session opens or closes, such as when
  you click + to open a new session on a host further down the list.

## [0.7.4] - 2026-11-17

### Added

- Komando now runs on Linux and macOS too. Each release has a Linux download (a `.tar.gz`
  with an `install.sh` that adds Komando to your app menu) and a macOS download (a `.dmg` for
  Apple Silicon Macs). One-click updates, running a shell as administrator, WSL shells, staying
  unlocked across restarts, the blurred window background and the tray icon remain
  Windows-only for now; on Linux and macOS the update prompt opens the release page.

### Fixed

- Opening a host's ⋯ menu keeps the sidebar at its current scroll position instead of
  jumping back to the top.
- Expand sidebar on hover no longer draws a solid black strip around the sidebar panels.

## [0.7.3] - 2026-11-17

### Added

- The theme and terminal color menus in Settings → Appearance show each entry as you move
  through them with the arrow keys or the pointer, so you can see it on the preview and in
  the window. Escape or clicking away puts the saved one back.
- A ☰ menu at the top left: Quick connect, New project, Import, switches for the sidebar,
  Expand sidebar on hover, the minimap and the command rail, Presentation mode, Lock vault,
  Settings, the welcome tour and About.
- Presentation mode (Ctrl+Shift+P or the ☰ menu) makes the terminal text larger for people
  watching your screen, fills the screen and hides the sidebar. A "Presenting" button in
  the title bar ends it. Its font size and what it hides are in Settings → Appearance.
- With the minimap off, the terminal has a plain scrollbar on the right: drag it, or click
  above or below it to jump there. Search matches are marked beside it.

### Changed

- The button that hides the sidebar is now beside Quick connect at the top of the sidebar.
  While the sidebar is hidden, a button next to the ☰ menu brings it back.
- `clear` (and Ctrl+L) now clears the screen and its scrollback: scrolling up no longer
  shows the old output. It isn't lost: scroll up after a clear and a Restore scrollback
  button at the top brings it back. Search, the minimap and Copy output leave it out while
  it's hidden. A terminal reset (`reset`) still erases it.

## [0.7.2] - 2026-11-17

### Added

- Right-click the minimap to hide it. Settings → Terminal turns it back on.
- A Reconnect button next to SFTP above the terminal starts a new connection for the
  session in the same terminal, keeping the earlier output above it.

### Changed

- The bar above the terminal no longer has Command history, Copy output and Copy as .txt
  buttons. Right-click the terminal to copy its output, or right-click a host for its
  command history.
- Hosts sit further in under their project in the sidebar, and the highlight on the open
  host starts inside the project's, so it's clearer which project a host belongs to.
- The host and project forms are split into pages: General, Sign-in, Jump hosts, Terminal
  and, for hosts, Remote desktop. The list on the left shows how many jump hosts and
  startup commands are set, and the Jump hosts page shows the way from this PC to the host.
  When something can't be saved, the form opens the page with the field to fix.
- The project form says, under its default user, key or password, jump hosts and startup
  commands, how many of its hosts use them and which hosts set their own.

### Fixed

- The theme settings in Settings → Appearance line up with the rest of the page.

## [0.7.1] - 2026-11-17

### Added

- Highlighting can be switched off: for everything under Settings → Highlights, or for a
  single host or project with the new Highlight output switch in its form. Full-screen
  programs such as vim and htop can now be highlighted too; that stays off by default.
- A Vault page in Settings lists every saved password and key once the vault is unlocked,
  with what signs in with each. Show reveals a password or key, Copy puts it on the
  clipboard for 30 seconds, and Delete removes it; hosts that used it ask for a password
  instead.
- A Mouse & clipboard page in Settings, with the copy and paste switches that were under
  Terminal and new ones. Your PuTTY-style clipboard choice carries over. Copied text now
  leaves out spaces and blank lines at both ends; a switch turns this off. New settings:
  - What a right-click does: open the menu, paste, or copy a selection and otherwise paste.
  - Paste with a middle-click.
  - Which characters end a word when you double-click.
  - Open links with Ctrl+click, Alt+click or a plain click.
  - Copy text with its colors, so it keeps the terminal's look when pasted into documents,
    mail or chat.
  - Paste text as one line.
  - Turn bracketed paste off for programs that show stray characters around pasted text.
- Restore tabs on start (Settings → Appearance → Behavior): Komando reopens the terminal
  tabs that were open when it closed, with the names you gave them. Hosts that sign in with
  a saved password wait for the vault to be unlocked. Remote desktops aren't reopened.
- Font weight and Bold font weight (Settings → Terminal) set how thick terminal text and
  bold text are drawn, from 100 to 900. Reset puts each back to the regular 400 or bold 700.

### Changed

- While files transfer, the window redraws only when the transfer ring's percentage
  changes or the transfers panel is open, rather than four times a second.
- The sidebar, quick connect and icon search do less work each time the window is drawn,
  which keeps Komando responsive with many hosts. Quick connect works out its matches when
  you type instead of on every redraw.
- Dragging the blur or font size slider no longer restyles the window when the value
  hasn't changed.
- Remote desktops copy only the parts of the screen that changed, and the connection no
  longer waits while the whole picture is copied, so busy desktops keep up better. VNC at
  reduced colors no longer allocates a buffer for every update.

## [0.7.0] - 2026-11-16

### Added

- Drag Project headings up or down in the sidebar to change their order. A drop indicator
  shows the new position, and the order is remembered after restarting Komando.

### Changed

- Scrolling terminal output reuses Highlight Rule results for rows that only moved, with a
  bounded cache that refreshes when the rules or dark/light background change.
- The minimap reuses its picture while output is unchanged, avoiding repeated scans of its
  terminal cells when the cursor blinks, the pointer moves or a selection changes.
- Heavy SSH output releases the terminal lock between smaller pieces so drawing and input
  can take their turn, while keeping UTF-8, escape sequences and synchronized updates intact.
- VNC moves rectangles within its picture without allocating and copying a temporary image.
- Settings → Appearance is reorganized. It shows the Theme and Terminal Colors of the mode
  in use, beside a live preview of the window and terminal; following Windows, the other
  mode's can be edited too. Mode and App icon are picked from pictures, the theme and
  terminal color menus show a miniature of each choice, and the window and sidebar
  settings have their own sections.
- Settings pages are easier to scan: explanations that only repeated a setting's name are
  gone, and the rest are shortened to what you need to know.

### Fixed

- With background blur on, the terminal now lets the blurred desktop show through as the
  intensity slider says. Its background was drawn twice, which kept it almost opaque even
  at 100%. The minimap opened over the output stays opaque so both remain readable.
- Minimap colors refresh when switching Terminal Colors within the same mode or when a
  program changes the terminal palette.
- Enter confirms the multi-line paste question, just like its Paste button, without sending
  an extra Enter to the terminal underneath.
- Pasted text can no longer end bracketed paste early by hiding a nested end marker, which
  could make the shell run the rest of a paste as typed commands.
- Taking longer than 15 seconds to check a new or changed Host Key no longer makes the
  connection time out after you click Trust.
- Clicking in the empty bars beside a fitted remote desktop no longer clicks the edge of the
  remote screen, and moving over them no longer drags the remote pointer to that edge.
- Sideways touchpad scrolling on a remote desktop is no longer lost when the gesture also
  moves slightly up or down.
- A Windows key released after switching away from Komando no longer turns later letters on
  a remote desktop into Windows shortcuts.
- Replacing a remote file or folder by upload keeps the old one until the new one is in its
  place, so a dropped connection at the last moment can't lose both.
- Replacing a remote file with an empty folder no longer gives the folder the file's
  permissions, which could leave it impossible to open.
- Copying a remote folder into one of its own subfolders is refused instead of copying
  itself over and over on servers without `cp`.
- In the File Browser, Shift+Up and Shift+Down now shrink the selection again when moving
  back towards where it started.
- Renaming a remote file without changing its name no longer removes spaces at the start or
  end of the name.
- Switching off RDP or VNC in Edit host only hides it from the host's menus, as described.
  Its port, account and saved password are kept for switching it back on.
- A saved key or password replaced in Edit host or Edit project, or no longer used, is
  removed from the vault instead of lingering there.
- Typing, pasting and Ctrl+Shift+V no longer reach the shell, or replace the question, while
  a Host Key or multi-line paste question is open.
- A link's underline goes away when the pointer leaves the terminal or output moves the link.
- The File Browser's path bar shows the current folder after Back, Forward or Up, F2 says
  when a folder can't be renamed in instead of failing afterwards, and an upload that
  finishes while a folder loads appears without refreshing by hand.
- Sizes just under 1 MB, 1 GB and so on show as "1.0 MB" rather than "1024 KB".
- Moving files to the folder they are already in says so instead of doing nothing.
- "Pick all" in the import list leaves out hosts already in Komando, as the first selection
  does.
- "Click again to delete" in Command History resets after a few seconds, so a much later
  click no longer deletes the history without asking again.
- A form's error message goes away as soon as you start correcting it.
- Clearer wording: singular counts ("1 line", "1 rule", "1 host goes"), a matching count in
  Disconnect all, the delete question for a Project without hosts, the project password
  hint, and a note that the RDP fit setting applies from the next connection.
- Ctrl+Shift with Enter, Backspace, Delete, Insert, Space or an F-key reaches the program in
  the terminal instead of being dropped; only Ctrl+Shift+ a letter or symbol is kept for
  Komando's shortcuts.
- Ctrl+Shift+W on a connected remote desktop asks before ending it, since programs on the
  remote side often use the same keys.
- AltGr characters (such as `@` on a German keyboard) type correctly on remote desktops,
  including over VNC and with a different keyboard layout on the remote side.
- With "Windows key and shortcuts" off for a remote desktop, the Windows key no longer opens
  the Start menu on the remote side as well as on this PC.
- A Ctrl, Alt or Shift held down before clicking into a remote desktop now applies to the
  next key, so Ctrl+C no longer arrives as a plain C.
- After F2 or Delete in the sidebar opens a dialog, closing it returns the keyboard to the
  sidebar instead of the terminal.
- In the File Browser, Enter confirms the delete question, Escape while renaming a favorite
  ends only the rename, and Enter on a selection of only folders explains that Download
  handles folders.
- A wrong VNC password on current VNC servers asks again, with the server's reason, instead
  of ending the session. Servers that offer only sign-ins Komando doesn't support (Apple,
  VeNCrypt) say so plainly.
- Touchpad scrolling on a VNC desktop scrolls as far as the gesture, instead of a whole
  notch for every small step.
- A VNC server that changes its screen size on its own (such as wayvnc) keeps showing the
  whole desktop.
- RDP says why Windows refused a sign-in when it isn't the password: a locked or disabled
  account, an expired password, or an account not allowed to use Remote Desktop. It no
  longer asks again for a password in those cases.
- An RDP server that accepts the connection but never answers stops trying after 30
  seconds instead of showing Connecting forever.
- A user name such as `ada@corp.example` signs in to RDP even when the host has a domain set.
- "The server closed the connection" replaces "not enough bytes" when an RDP server hangs up,
  and a slow SSH tunnel is no longer reported as an ended SSH session.
- A remote desktop that goes through SSH connects when the host's SSH session starts from
  another Project the host is in.
- A remote desktop connecting behind another session no longer takes the keyboard for its
  password question; the question gets the keyboard once the desktop is shown.
- Escape cancels a remote desktop's sign-in or certificate question in its own window too.
- Clicking beside a fitted remote desktop no longer moves the remote pointer to its edge
  when the button is released.
- Reconnecting a remote desktop in its own window on another monitor asks for the size and
  scale of that window.
- Choosing "Not now" at the vault's unlock after ticking Remember says the password wasn't
  saved.

### Security

- A host imported into one of your Projects that has a saved password or key no longer uses
  it: Komando asks for that host's password instead. A shared or imported file could
  otherwise point a host at its own server and receive the Project's password.
- The import review shows a new Project's own Jump Hosts and Startup Commands, and every
  Startup Command in full, so nothing that runs on connect can hide behind an ellipsis.
- Password questions name the machine they are for (`user@address`), so a Jump Host can't
  pass for another one.
- A server presenting a key of a new type for a host that already has a trusted key is no
  longer shown as a first connection: the question says which key type is already trusted.
- Startup Commands that answer a sudo password prompt in any language sudo uses are kept out
  of the library and shared Project Files, not only English and German ones.
- Updates are downloaded over HTTPS only, even through redirects, and the installer is
  checked again just before Windows Installer runs it. Only GitHub release pages are opened
  from the update notice.
- An RDP server can no longer make Komando reserve memory for an impossibly large desktop
  and close it, and SFTP refuses to download devices such as `/dev/zero` that never end.

## [0.6.6] - 2026-11-16

### Changed

- Disconnecting a remote desktop yourself removes its sidebar entry immediately. If the
  host or network disconnects it, the entry remains for reconnecting, with its last picture
  strongly blurred beneath the disconnected message.
- Remote desktop toolbars now have a window button: open the desktop in its own window,
  or bring it back to Komando, without reconnecting.
- On Windows, a dragged remote desktop row stays visible beside the pointer outside
  Komando's window, until it is dropped or the drag is canceled.
- Sidebar menus put New terminal, Browse files and Open in split view first, omit Show
  session when it is already visible, and use shorter desktop labels (Open VNC, Set up RDP…).
- Sidebar menus show keyboard shortcuts beside New terminal (Ctrl+Enter), Rename session
  (F2), and Disconnect or Close session (Delete).

### Fixed

- Collapsing the sidebar with a large Scrollback no longer waits for every terminal row's
  wider allocation on the UI thread. The sidebar responds while the terminal prepares its
  new width in the background.
- Resizing the SFTP File Browser updates a terminal with a large Scrollback more promptly:
  nearby widths share preparation, blank line endings avoid temporary allocations, and
  slow resizes no longer cause a long extra redraw delay.

## [0.6.5] - 2026-11-16

### Changed

- Host and local shell rows now show only + and ⋯ on hover. Disconnect and Close session
  remain in their right-click and ⋯ menus; individual session rows keep their × button.
- RDP and VNC are offered in every host's right-click and ⋯ menus by default, including
  existing hosts. Choosing an unconfigured protocol opens its port and password settings.
  Switch a protocol off in Edit host → Remote desktop to hide it from those menus.

### Fixed

- Komando closed when a sidebar row's ⋯ button (or Shift+F10) opened its menu while Windows
  notifications were available.

## [0.6.4] - 2026-11-16

### Added

- When Komando crashes, it now says why in its log (`logs\komando.log` in its data folder) and
  saves a crash report beside it (`komando-crash-….dmp`, the last three are kept). Send these
  along when reporting a crash.
- Shift+F10 (or the Menu key) opens the menu of the sidebar row you're on, so everything in
  it, such as opening a remote desktop or duplicating a host, works from the keyboard.
- Shift+F2 and Shift+Delete in the sidebar edit or delete the host.

### Changed

- Dragging the window around no longer redraws everything in it at every step, so the drag
  stays smooth even with busy terminals open.
- Resizing the window by an edge redraws at the new size right away. The content no longer
  stretches and then catches up with the edge.
- Komando no longer uses CPU redrawing its window while it is minimized or in the tray.
- In the sidebar, F2 and Delete act on the session a row stands for: they rename and
  disconnect it on a host's row as on its sessions' rows. On a host without sessions, or a
  project, they still edit or delete it.
- A host row offers only the buttons that leave its name readable: in a narrow sidebar the
  remote desktop button goes first (it is also in the ⋯ menu), then ×. A host whose click
  opens its desktop no longer repeats that in a button until it has a session.
- The ⋯, +, × and remote desktop buttons now share one size and style. The remote desktop
  button shows the same RDP or VNC tag as the desktop's session row, and × turns red under
  the pointer.
- Session rows always show the session's number, which no longer gets cut off in a narrow
  sidebar, and drop the SSH tag: the terminal icon already says it. In a narrow sidebar ×
  floats over the row's end instead of taking room from the title.
- A disconnected session's title is dimmer than a connected one's.
- The keyboard cursor in the sidebar shows only once you use the keyboard, no longer moves
  the row's content, and shows the row's buttons. A folded project holding the session
  you're in has a bar in its color, instead of a highlight that looked like hovering it.

### Fixed

- Komando could stop responding ("Komando is not responding") as soon as the pointer moved over
  a terminal, for example right after connecting to a host or after closing the host editor
  with Esc. Ctrl+clicking in a terminal could do the same. This came with clickable links in
  0.6.3.
- In the sidebar, a second Delete while "Disconnect …?" was asking disconnected the session
  without waiting for the answer. Sidebar keys now do nothing while a question is open.
- Disconnect and Disconnect all in the menus now also ask first while a command is still
  printing output, like × and Ctrl+Shift+W.
- A renamed session now shows its name in the sidebar wherever it is listed: after the host's
  name on the host's row, and on a remote desktop's row. A remote desktop in its own window
  shows it in that window's title.
- Session numbers are no longer given out again after closing the highest one; they start
  at 1 again only once all of a host's sessions are closed.
- A host's row is lit for its terminal shown beside another session in split view, also
  while its remote desktops are listed under it.
- The project row's + button sat on a patch of a different color.

## [0.6.3] - 2026-11-16

### Added

- Web links in terminal output are clickable. Hovering one that starts with `http://`,
  `https://` or `ftp://` underlines it; Ctrl+click opens it in your browser, and the
  right-click menu can open or copy it. Links programs mark themselves work too. Plain IP
  addresses and host names in logs stay plain text.
- The sidebar works from the keyboard. Ctrl+Shift+H moves into it (and back out). Use the
  arrows to move, fold and unfold, Enter to connect, Ctrl+Enter to open another session, F2 to
  edit a host or project or rename a session, Delete to delete or close, and Esc to return.
- A ⋯ button on each host and shell row opens the same menu as a right-click, including
  **Edit host…**.
- **Rename session…** in a session's menu gives it a name of its own, shown in the sidebar and
  the title bar.
- **Browse files** in a connected host's or session's menu opens its file browser.
- Ctrl+Enter in quick connect opens another session on the chosen host or shell.
- Disconnecting a session with × or Ctrl+Shift+W asks first while a command is still printing
  output.
- **Restart** in the tray icon's right-click menu closes Komando and opens it again.

### Changed

- With **Minimize to tray** on, the tray icon now shows the whole time Komando is open, not
  only while its window is hidden.
- In split view, a thin line now runs down the gap between the two sessions, so they stay
  clearly apart on dark themes.
- When a server's host key no longer matches the one you trusted, the warning now shows the
  trusted and the new fingerprint and offers **Replace key and connect**, instead of only
  blocking the connection. Replacing trusts the new key from then on; a key trusted in your
  OpenSSH known_hosts is replaced in Komando only, and that file is left unchanged.
- Opening a host's remote desktop no longer moves its terminal into a row of its own. The
  host's row stays its SSH session, and the remote desktop is the only row listed under it.
- A host row shows fewer buttons on hover: a labeled RDP or VNC button for the desktop the
  host opens first, + for a new terminal, ⋯ for the menu, and ×. The connection dot stays where
  it is, and every button has a tooltip. A narrow sidebar shows only + and ⋯.
- Session numbers count up and are no longer reused while a host has sessions open. The title
  bar names a second session "web01 #2", as the sidebar does, instead of "web01 (2)".
- With a host's sessions unfolded, the host's row no longer repeats their state and count.
- Quick connect unfolds the project of the host you open and scrolls the sidebar to it. A
  folded project holding the session you're in is highlighted.
- The sidebar's Downloads entry is now called Transfers, since it lists uploads too.
- The host form's hints now point to the sidebar for opening remote desktops.

### Fixed

- With Mica on, a maximized Komando could stay behind the Windows taskbar, for example after
  switching the taskbar from auto-hide to always shown. It now fits above the taskbar, and
  refits when the taskbar is shown, hidden or moved.
- The remote desktop toolbar's keyboard button is now labeled "Keys" and its menu arrow no
  longer spills out of the button.
- On a host whose click opens a remote desktop, +, Ctrl+click, New session and Ctrl+Shift+T
  only showed the desktop again. They now open another terminal.
- Dragging a session's row onto another project moved its whole host, with all its sessions,
  into that project. Session rows now only open in split view.
- The welcome tour pointed to RDP and VNC buttons in the title bar, which no longer exist.

### Removed

- The Close session button in the title bar. Close a session from its sidebar row, its
  right-click menu, or with Ctrl+Shift+W.

## [0.6.2] - 2026-11-16

### Added

- A welcome tour on the first start. It sets the options worth choosing straight away (theme,
  command history, copy on select, multi-line paste, the notification area and update checks),
  creates your master password, and shows how to import hosts from Tabby, MobaXterm or a
  project file, what the minimap does, how to set up RDP and VNC desktops, and a few more
  features. Skip any step or the whole tour; replay it from Settings → About.

### Fixed

- Restored the supplied serif “Komando.” wordmark in the app and README, without the
  terminal symbol on its left.
- README performance charts follow GitHub's selected theme and keep their labels readable
  on an opaque background, including when the system theme differs from GitHub's theme.
- Projects remember whether they were expanded or collapsed when Komando relaunches.
- Importing no longer marks a host as a duplicate just because another host has the same
  address and user. A host is only flagged when its name, address, port, user, jump hosts and
  startup commands all match, so profiles you duplicated and then changed are picked as new.
- An encrypted Tabby configuration now gets a clear explanation with the steps to switch
  encryption off in Tabby and a Try again button, instead of a generic error.
- The Review and Import buttons stay visible below the list while you scroll through a long
  import.
- Long host names on the import page are cut short instead of running into the duplicate
  labels.

## [0.6.1] - 2026-11-16

### Added

- New dark and light app icons. Choose either in Settings → Appearance, independently of
  the app theme; the choice is remembered and updates the taskbar and notification area.
- Remote desktops have a toolbar above the picture. It shows the protocol, the remote
  screen's size and the zoom, and has:
  - **Scaling**: fit to window, actual size (100%, panning as the pointer nears an edge) or
    stretch to fill. RDP can also resize the remote desktop to the window.
  - **Picture quality**: High, Medium or Low. VNC sends fewer colors; RDP leaves out wallpaper,
    animations and other visual effects. Changing it reconnects the desktop.
  - **Keyboard**: send Ctrl+Alt+Del, the Windows key, Ctrl+Shift+Esc or Print Screen, and
    choose whether the Windows key and system shortcuts (Alt+Tab, Ctrl+Esc), media keys
    and volume keys go to the remote desktop instead of this PC.
  - **View only**: watch without sending keyboard or mouse input.
  - **Full screen**: the desktop fills the screen; the toolbar slides in from the top edge.
  Each host remembers its choices.
- A thin outline marks where the remote picture starts and ends.
- Highlight rules can be edited in Settings → Highlights. Click a rule to change what it
  matches (text or a regular expression, case, a capture group), its text color, background
  and bold, with a live preview on a line of your own output. Add rules, move them up or down
  (the first match wins), delete them, and create or rename sets, without editing JSON.

### Changed

- Refreshed the Komando wordmark and README branding and screenshots.
- Ctrl+Alt+Del moved from the title bar into the desktop's toolbar, under Keyboard.
- Session rows under a host keep their SSH, VNC or RDP tag and state visible on hover; the
  close button has its own place at the end of the row.

### Fixed

- Hovering a menu item highlights it clearly in every theme. In Komando Default's dark mode
  the highlight was darker than the menu itself, so it was hard to see which item was under
  the pointer.
- Pressing Space on a password prompt's "Remember" checkbox ticks it and keeps the focus
  there. Before, it ticked and immediately unticked the box and jumped back to the
  password field.

## [0.6.0] - 2026-11-16

### Added

- Nine themes with light and dark variants: Komando Default, Sage Green, Noctua,
  AstroVista, QraftHive 1.0, Gold?, Mint Theme, FL-Theme and Salesforce. Each includes
  matching app and terminal colors, UI and terminal fonts, corner rounding and shadows.
- Terminal colors are chosen separately from the app theme, with their own dropdowns for
  dark and light terminals: Default (VS Code's standard terminal palette), Campbell,
  One Half, Solarized, Tango, Gruvbox, Dracula and Nord, or Match theme to use the app
  theme's terminal colors.
- Expand sidebar on hover (Settings → Appearance): the sidebar stays hidden and slides out
  over the terminal when you point at the window's left edge, like a browser's vertical
  tabs. It slides back once the pointer moves away; Ctrl+Shift+B still pins it open.
- Remote desktops can run in a window of their own: drag a VNC or RDP session's sidebar row
  out of Komando's window, or use "Open in its own window" in the title bar or the row's
  menu. Closing that window, or "Back to the Komando window", returns the desktop to the
  main window, still connected.
- A host's sidebar row shows a monitor button on hover for each remote desktop it offers.

### Changed

- Remote desktops appear as their own row under the host, marked VNC or RDP. Session rows
  under a host are smaller, hang from a guide line and show whether they are SSH, VNC or
  RDP, so they no longer look like hosts.
- The title bar no longer has SSH, VNC and RDP buttons, so it keeps its layout when you
  switch sessions. Switch between a host's terminal and desktop in the sidebar.
- New VNC desktops connect directly to the host by default, like other VNC viewers.
  Turn on "Through the host's SSH session" to tunnel VNC over SSH when the server
  allows port forwarding.
- Komando Default now uses flat black and white surfaces in dark mode and neutral
  light surfaces with a mint-green primary color in light mode. It uses Inter,
  JetBrains Mono, an 8 px base radius and no shadows.
- Theme previews show four adjacent color blocks in a narrower selector.
- Refined each theme's light and dark palettes with clearer surface hierarchy, readable
  secondary text and consistent accents. FL-Theme now has a true dark variant; Mint and
  Gold retain their signature colors in both modes.
- Buttons and controls use restrained rounding, with a 6–8 px base radius, and clearer
  hover, pressed and selected states.
- Theme selectors are dropdowns with names and palette swatches, hover highlighting
  and keyboard navigation.
- The terminal follows the theme's font unless a custom font is set. New settings use
  solid backgrounds, and removed theme selections fall back to Komando Default.
- The terminal uses the Default terminal colors unless you choose others, including after
  updating. Choose Match theme to keep the colors derived from the app theme.

### Removed

- The previous theme collection (Ember, Midnight, Ivory and the others). Saved selections
  switch to Komando Default.
- The tagline on the welcome screen and in Settings → About.

### Fixed

- In password prompts, Tab now stops on the "Remember" checkbox and Space ticks it, in
  terminal and remote desktop sign-ins alike.
- The window border and top edge use the theme's colors instead of the Windows accent
  color when "Show accent color on title bars and window borders" is turned on.
- Maximized windows can be dragged from the very top edge when background blur is enabled.
- The About icon has smoother rounded edges at different display
  scales. Its outer rim is trimmed and transparent edges use higher-quality resizing
  without dark or bright fringes.

## [0.5.5] - 2026-11-15

### Changed

- Restored the borderless, theme-colored text logo inside the app, including the welcome
  screen, empty session screen and About page. The sunrise app icon is retained.
- Default PowerShell and Command Prompt icons use Tabler outlines. WSL distributions use
  matching monochrome Simple Icons marks with theme-aware accents. Shell icons are clearer
  at 16 px and stay visible while idle; the new symbols are also available in icon search.
- The locked Vault indicator sits above Downloads, with its unlock popover opening upward
  beside it.

### Fixed

- The locked Vault label stays on one line in narrow sidebars, and secondary hints hide
  when needed so the Quick connect shortcut and Unlock text do not crowd the controls.

## [0.5.4] - 2026-11-15

### Changed

- New sunrise terminal icon throughout Windows, including the taskbar, tray,
  notifications, Start menu, installer and Settings → About, with matching favicon assets.
- New full-color Komando logo on the welcome screen, empty session screen, About page
  and README. Excess background is trimmed and exterior corners are transparent.

## [0.5.3] - 2026-11-15

### Added

- A PolyForm Noncommercial 1.0.0 license for Komando-authored code, permitting copying,
  modification and redistribution for noncommercial purposes. Third-party licenses remain
  applicable to their respective components.
- Full-color Devicon artwork for technology and Linux distribution icons, searchable alongside
  the existing icons in Project and Host forms and the Local Shell icon selector.
- Registered WSL 1 and WSL 2 distributions appear among detected Local Shells with matching
  distribution artwork. Local Shell icons can be selected manually or left on Automatic.
- Right-click a Host or terminal Session receiving output and choose **Notify when done**
  for a one-time Windows notification after four seconds of quiet. Click the notification
  to restore Komando and show that exact Session. Choose **Cancel notification** to stop
  waiting; disconnecting or closing the Session also cancels it.

### Changed

- Clipboard confirmations are concise and no longer suggest apps to paste into.
- Add and edit Local Shells in a focused dialog, keeping the Settings list compact and
  Save and Cancel visible while choosing an icon.
- Background hosts, sessions and collapsed projects show a small rotating green ring while
  receiving terminal output, replacing the static pulse icon. Visible and quiet sessions
  keep the normal connected dot. Session icons remain on the left; status indicators stay
  on the right and remain visible just before the close button on hover.
- The minimap emphasizes highlighted words at their original positions, with slightly wider
  failure matches and equally thick informational matches. Dense errors stay within their
  own rows so other log levels remain visible.
- Failure highlights use vivid red and warnings use bright amber so they are easier to spot
  in the terminal and minimap. Untouched default rules update automatically; customized
  highlight sets keep their colors.
- The README now focuses on host navigation, SSH logs, SFTP and host-linked remote desktops,
  with fresh dark-mode app captures. Benchmarks live with the performance details.

### Fixed

- The minimap's visible-area selection has rounded, inset corners that fit the terminal
  panel, including at the top and bottom of a full-height minimap.
- Ordinary text stays faint in the minimap on tinted themes, so error and warning
  highlights stand out from surrounding output.
- Launching Komando again restores the running window, including from the tray, instead
  of starting another copy with another tray icon. Administrator shell windows remain
  separate and close normally without adding notification icons.

## [0.5.2] - 2026-11-15

### Added

- Resize the sidebar by dragging the gap beside the terminal. The divider highlights on
  hover, and Komando remembers your preferred width between launches.
- The experimental MobaXterm importer now brings over direct RDP and VNC sessions, including
  their ports and RDP accounts, and opens each with its original protocol. The review identifies
  desktop sessions and lists preferences that stay behind. Desktops using an SSH gateway are
  left out with an explanation; passwords are never imported.

### Fixed

- MobaXterm imports preserve equals signs in startup commands, such as shell variable
  assignments. Sessions without a startup command no longer run an existing Project's commands.
  Mixed-case escape markers also work in commands and Jump Host lists.
- Timed vault unlocks now survive Komando restarts on your Windows account. Time with
  Komando closed counts toward the selected inactivity period; Lock now clears the saved
  unlock, and Until restart still locks when Komando closes.
- Short-lived local shells reliably report that they have exited, even when they finish
  before Komando's session event loop starts listening.

## [0.5.1] - 2026-11-15

### Changed

- Downloads stays visible in the sidebar, even before the first transfer or after the list
  is cleared. Its corner popup is wider and taller, with larger details and wrapping file
  names and messages.

### Fixed

- Starting and closing Local Shells releases their Windows console, pipe and process
  resources, including when the shell cannot start. A Windows console creation failure
  is reported as an error instead of crashing Komando.
- Portable updates use a separate download for each attempt. Opening another Komando
  window no longer removes an update being downloaded or waiting to be installed.
- With Minimize to tray enabled, the window's X button and Alt+F4 now send Komando to the
  notification area and keep sessions running. Exit in the tray menu still closes Komando.

## [0.5.0] - 2026-11-15

### Added

- RDP and VNC remote desktops inside Komando. Enable either in a host's Remote desktop
  section, then open it from the toolbar beside SFTP or the host's right-click menu. Each
  desktop has its own session, port and vault password; a host can open its desktop by default.
  Connect directly or through the host's SSH session, with VNC set to use SSH by default.
- Settings → Remote desktop controls RDP resizing and VNC sharing. Desktops scale down to
  fit the pane, forward keyboard and mouse input, and reconnect in place. RDP also has a
  Send Ctrl+Alt+Del action and checks server certificates before sending credentials.
- Initial desktop support covers RDP with TLS or NLA/NTLM, and VNC with no authentication
  or classic VNC passwords. Audio, clipboard and drive redirection, RD Gateway, Kerberos and
  VNC TLS/VeNCrypt are not supported yet; use SSH to protect classic VNC traffic.
- Optional Windows-style keyboard selection in Settings → Terminal: Ctrl+A selects the current
  recognized command, then all output on a second press; Ctrl+Shift+A selects all output.
  Shift+navigation selects text, Ctrl+Shift+Left/Right selects words, and Esc clears the selection.
  Off by default to preserve shell shortcuts; full-screen programs keep their keys.
- Cursor shape and blinking controls in Settings → Terminal. The default is a blinking line;
  terminal programs can still request their own cursor style.
- Experimental: import your SSH sessions from MobaXterm in Settings → Import. Komando reads MobaXterm.ini
  from Documents\MobaXterm or %APPDATA%\MobaXterm, or a file you exported from MobaXterm's
  sessions. Session folders become projects, an SSH gateway becomes the host's jump hosts and
  an execute command becomes a startup command. Passwords and keys stay in MobaXterm; the
  review lists, per host, a private key or proxy that doesn't come over, and how many RDP,
  VNC or other non-SSH sessions were left out. MobaXterm's file format isn't documented, so
  check the review before importing.
- Right-click a local shell, such as PowerShell or cmd, and choose Run as administrator. After
  you approve the Windows prompt, the shell opens in a new Komando window with administrator
  rights, and your current window keeps running as it was. That window shows an amber
  Administrator badge in its title bar, and every shell you open there runs as administrator.
- A "Stay unlocked" switch in the master password box. On, the vault stays unlocked for the
  auto-lock time set in Settings → Security; off, it locks again as soon as the host has signed
  in or the password is saved. Komando remembers your choice.

### Changed

- The logo above the sidebar is now a toggle: hide or show navigation with the button or
  Ctrl+Shift+B, giving the active session more room when it is hidden.
- The minimize, maximize and close buttons now look like those of other Windows 11 apps: flush
  with the top edge of the window, with the close button in the corner, instead of rounded
  buttons set in from the edge.
- The master password no longer covers the window. While the vault is locked, a "Vault locked"
  row sits at the top of the sidebar; click it, or open a host that needs the vault, and the
  password box opens beside it. The rest of the window keeps working while it's open, and the
  row goes away once the vault is unlocked.

## [0.4.4] - 2026-11-14

### Added

- Drag a host up or down in the sidebar to change its place within its project. A blue line
  shows where it will go; drop it on the project's name to put it at the top.
- Right-click a highlighted word in a terminal and choose Unhighlight to turn off the rule that
  colors it. The rule is switched off, not deleted, so you can turn it back on in
  Settings → Highlights.

### Changed

- Highlight rules no longer color the command you are typing, or commands you entered
  earlier. The prompt and the output are still highlighted.

## [0.4.3] - 2026-11-14

### Added

- Command history for each host: every command you enter in a host's SSH sessions is kept on
  this PC with its date and time, so you can see what *you* did there even after others have
  used the server. Open it from the clock button above the terminal or by right-clicking the
  host. Filter it, click a command to copy it, or copy the history as text or as a .txt file.
  If you change a host's address, older commands stay listed under the address they ran on.
  Commands typed after an extra space are left out, as in bash. Turn it off, or delete it,
  in Settings → Security; switched off, nothing is recorded. Deleting a host deletes its history.
- A small Caps Lock warning appears in focused password and passphrase fields, including
  the vault and jump hosts, and beside recognized password prompts in the terminal.
- Quick connect: Up and Down move through the results and Enter opens the selected one, so a
  host no longer has to be the first match to open it from the keyboard.
- Hovering a highlight rule in Settings shows its whole pattern when it is cut short.

### Changed

- The Highlights page uses Komando's own terminology without naming another application.
- The default highlight set now uses a calmer, consistent palette and more precise matches,
  with added RHEL coverage for SELinux, DNF, subscriptions, NetworkManager and Red Hat
  advisories. Normal service exits and zero-error counters no longer look like failures.
  Untouched saved defaults update automatically; customized sets are preserved.
- Colored output is taken in faster: Komando reads a whole color code at once instead of one
  character at a time, up to a tenth less time for a million colored log lines.
- Fast output fills a large Scrollback sooner: the memory for new Scrollback lines is prepared
  in the background while output arrives, instead of in between reading it. With a
  100,000-line Scrollback, the first 100,000 lines of a flood are taken in about twice as fast.
  Nothing is held in reserve once the Scrollback is full or the output stops.
- Quick connect shows a host's port when it isn't 22, and finds hosts by port or by a pasted
  `user@address:port`.
- Clicking beside an open host or project form no longer closes it and loses what you typed.
  Close it with Cancel, the close button or Escape.
- Quick connect's message for no results says what can be searched, instead of always
  pointing to adding a host.
- Fast output with a large Scrollback is taken in faster. Komando loads the oldest Scrollback
  line it is about to reuse ahead of time, and takes in all output that has already arrived at
  once rather than a few kilobytes at a time. A million colored log lines over SSH with a
  100,000-line Scrollback arrive in about 30% less time.
- Connections now prefer AES-GCM encryption when the server offers it: on current PCs it takes
  several times less work to decrypt than ChaCha20-Poly1305, which stays the choice for servers
  without it.
- Highlight Rules with word boundaries (`\b`) no longer slow every frame down while lines with
  accented, Cyrillic or CJK text are on screen. A word boundary now works as in JavaScript and
  Tabby: only ASCII letters, digits and `_` count as word characters.
- The minimap no longer holds up output while it works out the colors of new lines.

### Fixed

- The command rail stays hidden while all output fits in the terminal window.
- PowerShell and Command Prompt icons use artwork made for small sizes, selected for the
  display's scaling, so they remain clearer at the same sidebar size.
- The command rail no longer mistakes log output for a command when Enter is pressed in a
  pager or a pending command's line has been overwritten.
- A character could go missing from output when it came right after a non-ASCII character that
  arrived split across two network packets.

## [0.4.2] - 2026-11-14

### Changed

- Output reaches the screen faster. Komando now takes in plain text a whole run at a time
  instead of one character at a time: a million colored log lines over SSH arrive about a
  quarter sooner, and plain or full-screen output can take in up to twice as much per second.
- Less work for every frame. Komando lays out again only the lines that changed, so typing,
  a still screen and programs such as vim or htop that redraw a few lines take a small fraction
  of the time they used to per frame.
- Screens full of different characters (many scripts, emoji, accents) no longer slow every frame
  down: Komando keeps the shapes of the characters on screen instead of working them out again
  each time.

### Fixed

- While scrolled up, output from a program that scrolls only part of the screen could make the
  view show the wrong lines.
- Update checks wait until the new release has a download for your install type, so releases
  that are still being built no longer offer an update that cannot be installed.

## [0.4.1] - 2026-11-14

### Fixed

- Tab completes commands and paths in the terminal again instead of moving keyboard focus
  through the app. Shift+Tab also reaches the shell; Ctrl+Tab and Ctrl+Shift+Tab still switch
  Sessions.

## [0.4.0] - 2026-11-14

### Added

- Search the output: press Ctrl+Shift+F, or right-click and choose "Find in output…". Komando
  searches the whole scrollback, highlights every match and shows where you are ("3 of 24").
  The minimap marks the lines with matches too, and over the output its handle shows where
  matches are in the whole scrollback. Enter or Up steps to older matches, Shift+Enter or Down
  back to newer ones; Escape closes the search and leaves the match selected, ready to copy. Searches ignore case unless you turn on
  **Match case** (Alt+C), and **Regular expression** (Alt+R) takes the text as a pattern.
  Results keep up with new output, and searching never holds up typing, even in a scrollback
  of 500,000 lines. Ctrl+F still goes to the shell.
- Share a project with someone: right-click it in the sidebar and choose "Share project…" to
  save it as a `.komando` file. It holds the project's hosts with their host names, ports,
  users, jump hosts, startup commands, colors and icons, and never a password or key. The
  person you send it to adds it under Settings → Import → Komando project, where they pick
  the hosts and review them first; Komando asks them for each password the first time they
  connect.
- Startup commands can wait for text before they're typed. In the host and project forms each
  command is now a row with an optional "Wait for" field: type `sudo -i`, then wait for `# `
  and type `cd /srv`. A command without it is typed once the shell goes quiet, as before. If
  the text doesn't appear within a minute, the remaining commands are dropped and Komando
  tells you. Startup commands can't answer password questions, since they're saved
  unencrypted.
- Importing from Tabby brings login scripts over as startup commands. Scripts that use
  regular expressions or optional steps, or that type a password, stay in Tabby and are
  listed in the review.

### Changed

- The minimap now has a column of its own beside the output, as in VS Code, so it never
  covers output and is always there. The terminal is a little narrower to make room. To get
  the full width back, choose **Over output** in **Settings → Terminal → Minimap placement**.
- Over the output, the minimap is easier to find and keep open. A thin bar at the terminal's
  right edge shows where you are in the scrollback and lights up when you rest the pointer on
  it; the minimap then opens, or opens at once if you click the bar. It stays open as long as
  the pointer is on it, including after you drag and let go. When the pointer leaves, it waits
  a moment and then fades out. You can set how long to rest on the bar, from no delay to 1 s.
  Split panes that don't touch the window's edge get a minimap too.
- Dragging the minimap's slider now moves it from where you grabbed it instead of jumping its
  middle to the pointer. Clicking elsewhere on the minimap still jumps there. The slider
  brightens under the pointer.
- PowerShell and Command Prompt icons now use higher-resolution artwork for sharper
  rendering on high-DPI displays.
- Loading indicators no longer flash when work finishes almost at once. In the file browser,
  the footer and the title bar's SFTP button keep their spinner for at least half a second,
  then show a check that fades out after a moment. The "Loading…" message in place of the
  file list appears only if loading takes longer than about a third of a second, and
  "Checking…" in Settings → About stays long enough to read.
- When you cancel signing in to an SSH Session, the connection log now says "Press Enter to
  reconnect" under "Canceled."
- Dragging the window's edge stays smooth with a long Scrollback. Rewrapping 500,000 lines
  to a new width used to take most of every frame; now the text rewraps a few times a second
  while you drag and catches up when you let go. Shorter Scrollbacks still rewrap every frame.
- Copy output takes about 40% less time with a full Scrollback.
- Making a window or pane wider uses much less memory while the text rewraps. With a full
  Scrollback, a Session briefly needed up to three times its usual memory after becoming
  wider: with 500,000 lines at 350 columns, about 12.8 GB instead of 4.2 GB for a moment.
  Now it needs little more than usual. Becoming wider also takes up to a third less time with
  a long Scrollback, and tidying up afterwards takes up to two thirds less.
- Typing stays responsive while files upload in the file browser, as it already did for
  downloads. On a 10 Mbit/s link with 30 ms latency, keys showed over half a second late
  during an upload and now show about 25 ms late; on a 100 Mbit/s link with 50 ms latency,
  about 65 ms late before and 15 ms now. Uploads are about as fast as before.
- Hosts far behind Jump Hosts print output up to twice as fast. With 25 ms each way to a
  Jump Host and 25 ms more from there to the Host, 1,000,000 log lines took 2.5 s and now
  take 1.5 s; through two such Jump Hosts, 3.7 s before and 2.0 s now. Hosts reached
  directly, and Hosts next to their Jump Host, are as fast as before.

### Fixed

- Output stops soon after you press Ctrl+C during a flood of output, such as `cat` of a large
  file, also on slower connections. Since 0.3.7, everything the server had already sent kept
  scrolling past: on a 10 Mbit/s link with 30 ms latency for almost 4 seconds (1.3 seconds
  before 0.3.7), and on a 100 Mbit/s link with 50 ms latency for almost half a second. SSH
  Sessions now let the server send ahead only as much output as the connection needs, so the
  prompt comes back after about a tenth of a second on both. Floods are as fast as before, and
  faster on fast distant links: about 110 MB/s instead of 80 MB/s at 1 Gbit/s with 50 ms
  latency. Through Jump Hosts, output stops within about a fifth of a second too.
- When an SSH Session signs in after earlier attempts failed or were canceled, the
  connection log of those attempts is now cleared too, so the shell starts on a clean screen.

## [0.3.7] - 2026-11-13

### Changed

- Appearance now shows fourteen rounded theme thumbnails with matching app and terminal
  palettes: Ember, Midnight, Forest, Twilight, Rosé, Glacier and Obsidian for dark mode;
  Ivory, Sky, Sage, Lavender, Blossom, Sand and Slate for light mode. An orange outline and
  checkmark mark the selected theme, and existing theme preferences carry over.
- Komando opens faster, most noticeably on slower PCs: the graphics driver now loads while the
  rest of startup runs instead of after it. On a slow dual-core the window is ready about 0.2 s
  sooner.
- Large amounts of SSH output, such as a flood of log lines, come through up to four times
  faster. A million colored log lines that took about 4 seconds now take under 1 second.
- Several Sessions printing at once no longer hold each other up, and typing in a quiet
  Session stays quick while others print. Eight Sessions each printing half a million log lines
  finish more than twice as fast as before on a PC with eight or more CPU threads.
- Typing stays responsive while files download in the file browser. Downloads now keep only
  as much data on its way as the connection can carry, instead of a fixed amount that queued
  up ahead of your keystrokes: on a 100 Mbit/s link with 50 ms latency, keys showed about a
  third of a second late and now show about 15 ms late, and downloads are as fast as before.

## [0.3.6] - 2026-11-13

### Added

- Komando now keeps a log in `%APPDATA%\Komando\logs\komando.log`, including the details of
  any crash, to help track down problems. Set `KOMANDO_LOG=debug` for more detail.

### Changed

- The interface now uses the bundled Geist Sans font, including menus and overlays.

### Fixed

- The logo on the empty-session screen now uses the full theme text color, staying readable
  on light and dark backgrounds and updating when the theme changes.
- Accented letters typed with dead keys (´ then e for é on French, Spanish or German
  keyboards) and text from input methods for Chinese, Japanese or Korean now reach the
  terminal.
- Alt+F4 closes Komando and Alt+Space opens the window menu while a terminal has focus,
  instead of being sent to the shell.
- Characters typed with AltGr+Shift, such as Ą on a Polish keyboard, are no longer dropped.
- Downloads, saved settings and updates no longer fail when antivirus briefly holds a newly
  written file. Komando waits and tries again.
- Two Komando windows saving at the same time no longer interfere with each other.
- Folder downloads no longer stop when two remote names differ only in case ("README" and
  "readme") or by a trailing dot. The second one is saved as "readme (1)". Remote files named
  like Windows devices, such as `con` or `aux.log`, are saved as `con_` and `aux_.log`.
- Folder uploads read files under their real names, and skip broken links and unreadable
  items instead of failing the whole upload.
- Importing a private key saved by Windows tools as UTF-16 or with a byte order mark now
  works, and a key path starting with `~\` points to your home folder.
- A custom local shell whose path contains spaces, such as
  `C:\Program Files\PowerShell\7\pwsh.exe`, now starts reliably.
- Checking for and downloading updates now works behind company proxies. Komando uses the
  Windows proxy settings (or `HTTPS_PROXY`) and trusts certificates installed in Windows, such
  as those of a proxy that inspects HTTPS. Automatic proxy scripts (PAC) aren't supported yet.

### Security

- A file opened from the file browser by double-clicking it is now marked as downloaded from
  the internet, so Windows shows the same SmartScreen and security warnings as for a browser
  download. Files you only download are not marked.

## [0.3.5] - 2026-11-13

### Added

- Dialogs such as the host and project forms, delete confirmations, quick connect and the
  vault password now have a close button (✕) in the top-right corner. It does what Escape does.
- While files download or upload, a ring around the Downloads icon fills up with their
  progress. Several at once share one ring that adds up all their bytes, and the number
  beside it says how many are running. Until sizes are known, the ring turns instead.
- The update button beside Settings now has its own icon, an arrow rising out of a circle, so
  it no longer looks like the Downloads button above it. While the update downloads, a ring
  around it fills up, like the one on Downloads.
- A dot on the Downloads button shows that a download finished while the downloads panel
  was closed. It goes away when you open the panel.
- Import your SSH profiles from Tabby in Settings → Import. Komando finds Tabby's settings
  on its own (or you choose its `config.yaml`), lets you tick the profile groups and profiles
  to bring over, and shows a review before anything is saved. Each group becomes a project;
  each profile becomes a host with its name, host name, port, user and a matching icon.
  Profiles you already have in Komando are recognized and left unticked. Passwords, keys,
  jump hosts, login scripts and colors are not imported; the review lists, per host, each
  setting you changed in Tabby that doesn't come over.

### Changed

- Release downloads use filenames containing the release version, such as
  `Komando-0.3.5-x64.msi` and `Komando-0.3.5-x64.exe`, without unversioned copies.
  README download links open the latest release so you can choose the installer or
  portable EXE.
- The SFTP browser's right-click menu is shorter: Rename, Copy to… and Move to… are hidden
  unless you switch them on in the new Settings → File browser page. F2 still renames.
- "Copy full path" in the SFTP browser's right-click menu is now called "Copy as path".
- Jump hosts are now typed in where you use them instead of being saved hosts. In the host and
  project forms, add as many as you need, each with user, host name or IP, port and a "Set
  password" button that saves the password in the vault. Komando signs in to them top first.
  A host goes through its project's jump hosts first, then its own; a switch turns the
  project's off. Your existing jump hosts are converted automatically and the hosts stay.

### Fixed

- Resizing the window, opening the SFTP browser or a split view no longer leaves a session
  holding much more memory than its output needs. With a long scrollback, making the window
  even one column wider used to double that session's memory until Komando closed.
- "Jump to here" in the SFTP browser now changes the terminal's directory: to the folder,
  or for a file to the folder it is in. If a program such as an editor has the terminal,
  the browser says so instead of typing into it.

## [0.3.4] - 2026-11-13

### Added

- Split view: drag a host or local shell from the sidebar onto the terminal area to open
  it beside the session you're in. A blue outline shows which half it takes as you move
  the pointer, and letting go opens it there. Click either side to type in it; drag a side
  onto the other half to swap them. "Open in split view" in an item's right-click menu does
  the same, and the split view button in the title bar goes back to one session. Dragging
  the host you're in opens a second session of it beside the first.
- Drag a host onto another project in the sidebar to move it there. The project lights up
  while the host is over it. Open sessions go with the host and stay connected; from then
  on it takes the new project's defaults.
- "Duplicate host…" in a host's right-click menu. It adds a copy with the same settings
  and sign-in below the original, then opens the copy's form so you can rename it or
  change its address.
- The SFTP button and the file browser show a turning loader while SFTP starts and while a
  folder loads.

### Changed

- Once an SSH connection has signed in, its connection messages (host key check, signing
  in) are erased, so the shell starts on a clean screen. If connecting fails, they stay so
  you can see why.
- Dragging a selection past the top or bottom of the terminal now scrolls once per screen
  refresh instead of in jumps 25 times a second, so it looks smooth on 120 Hz and faster
  displays.

### Fixed

- Failed Vault saves leave Credentials as they were before the attempted edit, so an
  unsuccessful addition, password change or removal cannot take effect in memory or be
  written by a later save.
- Folder downloads stop safely when different remote names become the same Windows file
  or folder name, instead of overwriting a file or merging folders silently.
- In split view, dragging files from one File Browser into the other no longer moves
  files with matching paths on the wrong Host.
- If your list of hosts can't be read at start, Komando keeps the file under a new name
  and tells you, instead of replacing it with an empty list the next time it saves.
- Creating a vault never replaces one that already exists, for example one created in
  another Komando window while the master password dialog was open.
- Settings, hosts and the vault are written to disk completely before they replace the
  old file, so a crash or power cut can't leave an empty file behind.
- A setting that can't be saved now shows a message instead of being lost silently.
- Messages in the corner disappear after about 4 seconds, instead of staying for up to
  24 seconds.
- Ctrl+Shift+K and Ctrl+, no longer close an open host or project form and lose what
  you typed.
- "Copy as .txt" twice in the same minute no longer overwrites the first file.
- Copying a folder on the server and uploading a folder skip links to folders, as
  downloads already did, instead of following a link that loops.
- When creating a folder fails during an upload, the message names the folder that
  failed instead of the upload's destination.
- A failed update download no longer leaves its partial file in the temporary folder.
- When Highlight Rules can't be combined, the Highlights page says so instead of
  highlighting nothing without explanation.
- The minimap's viewport box now gets brighter while you drag it, as intended.
- "Clear successful" and "Clear failed" in Downloads only appear when there is something
  to clear.
- An empty folder you can't write to no longer suggests dropping files into it.
- Highlights in the minimap no longer use stale results after Highlight Rules change.
- "Keep both" works when uploading into a folder other than the one shown, including
  files dropped onto a folder row, and avoids numbered filenames already in that folder.
- Copying or moving files to their own folder works when its path has a trailing slash
  or `.`. Copies get a numbered name; moves leave the files where they are.
- Password, Host and Project saves report write failures. Failed Host or Project edits
  leave the library unchanged, and failed deletions keep the item and its Sessions open.
- Keys imported by a Host or Project form are cleaned up if the form cannot be saved,
  so retrying does not leave unused copies in the Vault.
- Starting a Session uses the last full-width terminal size, avoiding a half-width start
  after split view or the File Browser has narrowed another terminal.
- Keyboard shortcut labels (Quick connect, Settings, Back to sessions) sit in the middle
  of their outline instead of touching its top edge.
- The SFTP, copy and close-session buttons in the title bar respond to every click on
  Windows. Before, a click could be taken as grabbing the title bar and do nothing, and a
  double click on one of them maximized or restored the window.
- With background blur on, Windows no longer draws its own minimize, maximize and close
  icons behind Komando's window buttons, so each button shows one icon again.

### Security

- "Copy as .txt" files, which can contain anything printed in the terminal, are deleted
  from the temporary folder after a day.
- A key passphrase typed at sign-in is wiped from memory after use.

## [0.3.3] - 2026-11-12

### Fixed

- Simultaneous file and folder downloads with matching names choose separate destinations
  on Windows, including when Windows reports a filename collision as "Access denied".

## [0.3.2] - 2026-11-12

### Added

- A download icon beside Settings at the bottom of the sidebar appears when an update is
  available. Hover for the new version and release highlights; click to download, install
  and restart Komando. The icon shows download progress and keeps update errors in reach.

### Changed

- In-app updates reopen Komando automatically after installation, for portable copies and
  MSI installs. Installed copies keep their per-user or all-users scope; Windows asks for
  administrator approval when needed. If installation fails or is canceled, Komando reopens
  with an explanation. Updating closes open sessions.

### Fixed

- Large Project libraries stay responsive while terminals stream output. The sidebar resolves
  Hosts once per frame and builds only the visible Host or Local Shell, avoiding repeated
  searches and copies of entire Projects.
- Highlighted terminal output uses precomputed readable colors for both dark and light
  Themes, reducing repaint work while preserving Highlight Rule precedence and custom backgrounds.
- Concurrent downloads with matching filenames reserve their destinations without blocking
  SSH processing. Existing files and partial downloads keep their names and contents.
- The Windows title bar uses one consistent background with Mica enabled, removing the
  dark rectangle behind the window buttons and covering stray native caption pixels beside
  them. The rounded hover effects and window actions are unchanged.
- Update downloads use a fresh installer filename for each attempt, avoiding "Access is
  denied" when Windows still has an earlier installer open. Brief Windows file locks are
  retried, and download errors now name the file operation that failed. Old downloads are
  cleaned up after a week without removing recent downloads another Komando window may need.

## [0.3.1] - 2026-11-12

### Changed

- The minimap stays hidden until you hover at the window's far-right edge for a third of a
  second. Click or drag it to scroll, then move away to hide it. Selecting text does not
  open it. Its background hides the output underneath while it is open; terminal columns
  and line wrapping stay unchanged, even while new output arrives.

## [0.3.0] - 2026-11-12

### Added

- When `sudo` asks for your password in an SSH session, Komando shows "Press Enter to use your
  sign-in password" after the prompt. Press Enter and it types the password you signed in to
  the host with, saved or typed; press any other key to type your own. It is offered only when
  sudo asks for the user you signed in as, and not again right after it was rejected. Sessions
  that sign in with a key have no password to offer.
- Settings → Local shells lists the shells at the top of the sidebar. Switch off "Show in
  sidebar" for the ones you don't use (Command Prompt, say), remove them, or add your own with a
  name, program and arguments, such as WSL or Git Bash. Hidden shells are still found by quick
  connect. "Restore detected shells" brings back the ones found on this PC.
- The sidebar shows which sessions have a command at work: while output keeps coming in, such
  as from `tree /`, `tail -f`, a build or `top`, the session's dot turns into a green pulse
  line, on its group and on a folded project too. It goes back to a dot a few seconds after the
  output stops. Typing and quick commands like `ls` don't trigger it.
- Right-click in the terminal for a menu: Copy, Paste, Paste selection (types the selected
  text at the prompt), Select all, and Copy output or Copy as .txt for the whole output. With
  the PuTTY-style clipboard on, right-click still pastes and Ctrl+right-click opens the menu.
  When a program such as vim or htop uses the mouse, right-click goes to it and
  Shift+right-click opens the menu.

### Changed

- A host or shell with several sessions is now a group in the sidebar: its row shows how many
  sessions it has and folds them away with the chevron. Each session's row shows the title its
  shell set (such as `user@web01: ~`) or "Session 2", with its number, and has its own close
  button. The group's row no longer has one, since it closed whichever session you used last;
  right-click it for "Disconnect all". Closing the session you are on shows another session of
  the same host or shell.
- A hidden or removed shell stays in the sidebar while it has sessions open.
- The vault's auto-lock goes up to 7 days: 5, 15 or 30 minutes, 1 or 8 hours, 1 day, 7 days,
  or "Until restart", which keeps it unlocked until you close Komando. "Until restart" is the
  default for new installs; existing installs keep their current setting (30 minutes unless you
  changed it), which Settings → Security can change.
- The window buttons (minimize, maximize, close) are rounded like the rest of Komando and sit
  inside a slightly taller title bar, with room between them and the terminal's colored top
  edge; the close button's red no longer runs into it. The close button lines up with the
  terminal's right edge, and the window's top-right corner still closes a maximized window.

### Fixed

- Selecting text keeps following the mouse when you drag past the terminal, onto the sidebar
  or out of the window. Dragging above or below the terminal scrolls the output along, faster
  the further you go, so you can select more than fits on screen.
- Hovering a folded project no longer puts its add button on top of the "1 live" count; the
  count makes way while the pointer is over the row.
- A new terminal no longer lets you scroll up into a few empty lines above the first output,
  and the minimap stays hidden until there is output to scroll back to. The shell now starts
  at the terminal's real size instead of being resized right after it starts, and empty lines
  a shell leaves above the prompt when the window is resized are dropped.

## [0.2.8] - 2026-11-12

### Changed

- Komando no longer asks for the master password when it starts. It asks only when something
  needs the vault: connecting to a host that signs in with a saved password or key, saving a
  password, importing a key file, or unlocking from Settings → Security. Several hosts opened
  at once share one prompt.
- The master password dialog is easy to tell apart from a server's password question: it
  carries the vault badge and an orange top edge, says why it is asking, and notes that this is
  your Komando password, not the server's. When connecting, "Type the server password instead"
  skips the vault for that connection; Escape does the same.
- File transfers are much faster to servers that are far away. A folder of many small files
  transfers several files at once instead of one after another (about 30 times faster with
  50 ms between you and the server), large downloads are about 3.5 times faster, and large
  uploads about 4 times faster. Deleting a large folder on the server is faster too.
- Many transfers on one connection take turns instead of all running at once: a transfer
  waiting for others says "Waiting for other transfers" in Downloads. Selecting a thousand
  files and downloading them, or starting several large downloads on a slow connection, no
  longer fails.
- Uploading many dropped files starts right away. Before, Komando checked the names on the
  server one at a time first.

### Fixed

- Downloading the same file twice at the same moment broke both downloads; each now gets a file
  of its own ("name (1)"). An upload started while another upload to the same place is still
  running is refused instead of breaking the first one.
- Selecting a large number of files and downloading them no longer fails with "The server
  reported a failure" (the server's limit on open files).
- Uploading a folder with very many files no longer freezes the terminals while Komando looks
  through the folder.

### Removed

- The `--locked` start option, which skipped the startup unlock screen. There is no such screen
  any more.

## [0.2.7] - 2026-11-12

### Fixed

- A connection question (user name, password, host key) is a proper dialog: the window behind
  it is dimmed and can't be used until you answer or cancel it, and Escape cancels it. Before,
  the sidebar stayed clickable, so a second dialog such as Edit project could open while the
  question was still waiting behind it.
- Only one dialog opens at a time: Quick connect, Edit project, Add host and delete
  confirmations wait until an open connection question is answered.
- Selecting text in a dialog's field by dragging past the dialog's edge no longer closes the
  dialog. It closes when you press outside it.

## [0.2.6] - 2026-11-12

### Fixed

- Typing into a connection question (the user name or password asked while connecting) works
  again. The keys went to the terminal behind it, so the field stayed empty.

## [0.2.5] - 2026-11-12

### Added

- Windows minimizes to the notification area by default, keeping Sessions running. Click the
  Komando tray icon to restore, or right-click for Show Komando and Exit. Turn this off in
  Settings → Appearance → Minimize to tray to use normal taskbar minimization.

### Changed

- When connecting asks for a user name or password, the question has a "Remember for this host"
  checkbox. Tick it and, once you are signed in, Komando saves the user name with the host and
  the password in your vault. This replaces the "Save the password?" question that came after
  signing in.
- Connection questions (user name, password, host key) appear in the middle of the terminal
  instead of at the bottom.
- The "SSH" tag in front of each connection-progress line is muted gray text instead of a
  bright inverted block.
- The host and project forms no longer fill empty fields with examples ("e.g. deploy",
  "e.g. web01", …); the field labels say what goes where. The icon search reads "Search icons".

### Fixed

- Terminal text aligns vertically with the cursor on Windows, including when starting a new console.
- Window buttons no longer show ghosted icons behind them when the Mica background is enabled.
- The SFTP file list keeps its Size, Modified and Perms columns lined up under their headings,
  however long the file names are.

## [0.2.4] - 2026-11-12

### Fixed

- Windows background blur now configures the wallpaper backdrop directly and clears it when
  switched off. If Windows cannot enable it, the window keeps an opaque background.
- Removed duplicate background layers that obscured the wallpaper blur in Sessions and Settings.

## [0.2.3] - 2026-11-12

### Added

- The installer asks who Komando is for. **Install for me only** puts it in your user folder
  and needs no administrator rights; **Install for all users** puts it in Program Files for
  everyone who signs in to the PC, and Windows asks for administrator rights. A new install
  starts on "for me only"; if Komando is already installed for all users (as every version up
  to 0.2.2 was), that is preselected, so the update replaces it instead of adding a second copy.
- The installer ends on a page that says Komando is installed, with a ticked "Open Komando now"
  box. Repairing or removing Komando from the installer says what happened too.
- Updating from Settings → About runs the installer for an install for one user as well, and
  says whether Windows will ask for administrator rights.

### Fixed

- Validation errors in the Project and Host dialogs stay visible above the action buttons,
  even when the form needs scrolling.
- Settings navigation, themes, switches and shared buttons expose their names and states to
  Windows accessibility tools and can be reached and activated with the keyboard.

## [0.2.2] - 2026-11-12

### Changed

- The add/edit host and new/edit project dialogs are wider and lay their sections out in two
  columns side by side, so most of the form fits on screen without scrolling. On a window
  narrower than about 940 pixels they keep the single column.
- Local shells show their own icons, as in Windows Terminal: PowerShell 7, Windows PowerShell
  and Command Prompt each have theirs, and WSL and Linux shells show Tux. In the sidebar, quick
  connect and on the start screen.
- The new Komando logo (">_Komando.") in the title bar, on the start, unlock and empty
  screens and in Settings → About, drawn in dark or light to match the theme. The app icon
  stays the same.
- The minimap lies over the terminal's right edge, like VS Code's, instead of taking a column of
  its own: the terminal gets its full width back. It is as tall as the output (up to the
  terminal's height) and its width follows the terminal's.

### Fixed

- The SFTP button above a session looks unavailable (faded, no pointer) while the session is
  connecting or disconnected, and says why when you hover it, instead of looking clickable.
  An open file browser can still be closed with it.
- The minimap no longer shows a box you can drag when there is nothing to scroll, such as a new
  session with just its prompt. It appears once output has scrolled off the screen, and stays
  out of the way of full-screen programs such as vim and htop.
- The minimize, maximize and close buttons answer a single click again after you resize the
  window with a dialog open. Before, only a double click did anything.
- Clicking beside the username or password question shown while connecting no longer takes the
  keyboard away from it, and clicking its field puts the cursor back there. The terminal behind
  the question no longer starts a text selection either.

## [0.2.1] - 2026-11-12

### Changed

- Refreshed the README screenshots to show the current terminal, SFTP browser and highlight settings.

## [0.2.0] - 2026-11-12

### Added

- An SFTP file browser beside the terminal. Click **SFTP** above an SSH session (or press
  Ctrl+Shift+E) and the server's files open on the right, over the session's own connection:
  no second login. Drag the divider to give it more or less room; each session keeps its own
  folder and history.
- Browse with back, forward and parent folder, click a folder in the path to go there, or click
  the path to type one. Sort by name, size, date or permissions; hidden files can be shown or
  hidden.
- Upload and download files and whole folders, from the toolbar or by dropping files from
  Explorer onto the list (or onto a folder in it). Create folders, rename, copy, move and delete,
  for one item or a whole selection, from the right-click menu or each row's ⋯ button. Drag
  files onto a folder to move them there.
- Favorite folders behind the star next to the path. A favorite can be for all hosts (handy for
  `/var/log` or `/etc/nginx`) or for one host only, and can be renamed and reordered.
- Files and folders you can't open show a lock; hover it, or the permissions, to see who owns
  them and what you may do. Actions you aren't allowed to take are grayed out, and permission
  errors say so plainly.
- A Downloads entry in the sidebar, once you have transferred something. It lists every
  download and upload from every host, with progress, and a number for transfers that are
  running or failed. Open a downloaded file, show it in its folder, copy the file itself to
  paste elsewhere, or copy its path. Failed transfers say why and can be retried.

### Fixed

- Downloads never leave a misleading file behind: a file you aren't allowed to read is not
  saved as an empty file, and a download that fails or is canceled midway is removed instead
  of being left half-written. Existing files in Downloads are never overwritten; a second copy
  gets a name like "app (1).conf". Genuinely empty files still download.

## [0.1.17] - 2026-11-12

### Added

- Jump hosts. A host that can only be reached from another host now says so under
  "Reached through": pick the host it goes through, which can itself go through another.
  While connecting, Komando shows the way there as a row of cards, one per host, starting from
  this PC. Green shows how far the connection has got, and a red card with an ✕ shows where it
  failed and why, with Retry and Edit host right there. Questions about trusting a host key or
  typing a password show on the page too, and name the host they are for.
- Startup commands. Lines you give a host or a project are typed into the shell once it is
  ready, as if you typed them: `cd /srv/app`, `sudo -i`, `tmux attach`. A project's commands
  run first, then the host's own; a host can skip the project's. If a command asks for a
  password, Komando waits until you have answered before typing the next one.

### Changed

- Projects now set defaults for their hosts in one place: user, key or password, jump host and
  startup commands. Before, a project's default user and password could only be set by
  saving a typed password. In the host form, each of these says where it comes from: the
  project, the host itself, or neither (ask each time, or connect directly).
- Deleting a host that others are reached through says which ones; they connect directly
  afterwards.

## [0.1.16] - 2026-11-12

### Changed

- A new start screen for when you haven't added anything yet: what Komando is, and one click
  to add a connection, create a project or open PowerShell, Command Prompt or your local shell.
  A connection added there goes into a new project, "My servers", which you can rename later.

## [0.1.15] - 2026-11-11

### Added

- Mouse support in terminal programs. vim, htop, tmux, mc and others that ask for the mouse
  now get clicks, drags and the wheel, so you can click to place the cursor in vim, pick a pane
  in tmux or press htop's buttons. Hold Shift to select text as before.
- Programs are told when Komando gains or loses focus, if they ask (vim and tmux use it, for
  example to reload files changed elsewhere).
- Programs can ask for the terminal's colors and size. vim and neovim now pick their dark or
  light colors to match your theme.
- The cursor takes the shape programs ask for: a bar in vim's insert mode, an underline in
  replace mode.
- Strikethrough text, and underlines in their own color (as spell checkers and language
  servers draw them).

### Changed

- Box-drawing lines, block characters and Powerline separators are drawn by Komando instead of
  the font. Borders in tmux, vim splits, htop, mc and prompt themes join up without gaps
  between rows.
- The terminal draws much faster under heavy output: each character is laid out once and
  reused, instead of every line being laid out again on every frame.

### Fixed

- Wide characters (Chinese, Japanese, Korean), emoji and icon fonts no longer push the rest of
  the line out of its columns.
- Accents typed as separate characters (combining marks) are shown instead of dropped.
- The mouse wheel in less, man and other full-screen programs scrolls by line in the mode the
  program set, and stops when the program turns that off. Small touchpad scrolls add up
  instead of being lost.
- Ctrl+Alt+letter, Ctrl+/ and Alt with Enter, Tab, Backspace or Escape send what terminal
  programs expect.
- The tab title goes back to the host's name when a program such as vim resets it on exit.
- SSH sessions: backspace over accented and other non-ASCII characters at a shell prompt
  deletes the whole character, and the remote side knows the terminal's size in pixels.
- SSH sessions no longer stall when a program starts a synchronized screen update and never
  finishes it, and the remote shell's exit code is kept when a server ends the output before
  sending it.

## [0.1.14] - 2026-11-11

### Added

- Themes. **Settings → Appearance** offers seven dark themes (Ember, Midnight, Forest, Dusk,
  Rosé, Glacier, Graphite) and seven light ones (Ember, Sky, Sage, Lavender, Blossom, Paper,
  Graphite). Each colors the app and the terminal together: the accent, grays tinted to
  match, text and the terminal background. You pick a dark and a light theme separately, so
  each mode keeps its own colors when you switch or when Windows switches for you.
- Themes are shown as bubbles with the theme's background, text and accent; click one to use
  it. The mode in use is marked **In use**.

### Changed

- **App theme** is now called **Mode** (Dark, Light, System).
- Primary buttons pick dark or white text, whichever reads better on the theme's accent.

## [0.1.13] - 2026-11-11

### Fixed

- In the sidebar, hovering a host showed the + and × buttons on top of its status dot. The dot
  now hides while the buttons are shown, and the buttons' backdrop matches the row.

## [0.1.12] - 2026-11-11

### Added

- Updates from inside Komando: **Settings → About** checks GitHub for a newer release and installs
  it with one click.
  - A portable `komando.exe` is swapped in place, and **Restart now** finishes the update.
  - An installed Komando downloads and starts the new installer, which asks for administrator
    rights and replaces the old version.
  - Downloads are checked against the size and SHA-256 checksum GitHub lists before anything is
    replaced.
  - Komando looks for a new version when it starts; turn that off with **Check automatically**.
    Nothing is downloaded without asking. When a new version is found, the sidebar's Settings
    button shows **Update**.

## [0.1.11] - 2026-11-11

### Fixed

- Sessions you aren't looking at no longer make the window redraw. Any output in a background
  session redrew the whole window, sidebar included, so with many busy hosts Komando kept the
  CPU and GPU busy even when the visible terminal was quiet. In a test with 24 hosts each
  streaming 400 log lines a second and the visible session idle, CPU use dropped from more
  than three cores to under a tenth of one.
- The sidebar builds only the rows in view, so hundreds of hosts no longer slow every redraw.
  It took about 5 ms per frame with 300 hosts and now takes about 0.3 ms.

## [0.1.10] - 2026-11-11

### Added

- Right-click menus in the sidebar. On a host: connect or show its session, open another
  session, disconnect, **Edit host…**, **Copy address** and **Delete host…**. On a project:
  **Add host…**, **Edit project…**, collapse or expand, and **Delete project…**. On a nested
  session: reconnect, disconnect or close it.
- Hosts and projects can be edited (name, address, user, port, key, color, icon) and deleted.
  Deleting asks first; it closes their open sessions, and saved keys and passwords stay in the
  vault. Deleting a project also deletes the hosts that belong to no other project.

- Komando draws its own title bar, so the top of the window matches the app instead of the
  standard Windows bar. The KOMANDO wordmark sits over the sidebar, the active session's name,
  address and actions sit over the terminal, and minimize, maximize and close are at the right.
  Dragging, double-click to maximize, snap layouts and resizing from the top edge work as
  before.

- Icon picker with search for hosts and projects. You can choose any of the roughly 1,800
  bundled Lucide icons instead of eleven. Without a search it suggests icons for servers and
  infrastructure. A search matches names and words in names, so "backup" finds
  "database-backup". Hover an icon to see its name.

### Fixed

- Long logs no longer slow the terminal down:
  - The minimap remembers how it drew each line and only works out lines that changed, so
    repainting it while you scroll or while output streams is about 10× cheaper.
  - With a full scrollback, the command rail no longer rescans every scrollback line each
    time a new line arrives; it follows the lines as they move up (about 100× cheaper with
    100,000 lines of scrollback).
- Clicking a field in a dialog (Add host, New project, Quick connect) while a session was open
  moved the keyboard focus to the terminal behind the dialog, so typing went into the session.
  Clicks now stay in the dialog.

### Changed

- Komando's accent color is orange instead of purple: buttons, switches, selections,
  sliders, the active settings page and the terminal's text selection. Primary buttons have
  dark text, which reads better on orange.
- The Add host and Edit host form is laid out properly:
  - the project's badge in the header;
  - labeled fields, with address and port side by side, and the project's default user shown
    in the empty User field;
  - a **Sign-in** choice (password or the project's credential, a key file with **Browse…**,
    or the host's saved key) that explains what each option does;
  - the icon picker and a clear error banner.

  Enter saves from any field.
- Dialogs use the window's height, so taller forms fit. In small windows the host form's
  fields scroll, and its buttons stay in view.
- The sidebar starts with Quick connect; the wordmark moved up into the title bar.
- The project-colored line on top of the terminal follows the terminal's rounded corners and
  tapers off down their curve, instead of a straight bar that stopped short of them.
- The session's close button shows an unplug icon, so it can't be mistaken for the window's
  close button in the same bar.
- Dialogs leave the title bar uncovered, so the window can be moved or closed while one is
  open.
- The dark theme is a soft deep gray instead of near-black, which is easier on the eyes in
  long sessions. This includes the terminal background (#1a1a1e). The terminal's black and
  bright-black colors are lighter so dimmed output stays visible on it.

## [0.1.9] - 2026-11-11

### Changed

- The strip above the terminal names the session (for example **web01**) before its
  user@address:port, so you can always see which server you're typing into.
- Secondary text (hints in Settings, the session address, section labels) has more contrast,
  most noticeably in the light theme.
- The minimap dims plain text and keeps colored text strong, so errors and warnings stand
  out. The box marking what's on screen now has an outline.
- Command rail marks are easier to see.
- Highlights settings: single rules get smaller, neutral switches, so the set's own switch and
  the rule colors stand out. Hover **regex** or **Aa** to see what they mean.
- Highlight colors are adjusted to read at 4.5:1 or better on the terminal: very light
  colors are darkened on a light terminal (previously only to 3:1), and very dark colors are
  lightened on a dark one. Rules that set their own background keep their colors as they are.
- Highlights settings show each pattern as a small chip around its text instead of a
  full-width bar that looked like an input field.
- Switches that are off show their track clearly, and sliders use the same purple as the
  other controls.
- First run: the "there is no recovery" warning stands out, and the skip button reads **Set
  up later**. Warning text in the light theme is a darker amber, so it reads at 5:1.
- Red buttons have more contrast in the dark theme.
- Settings → Security shows "1 saved" instead of a bare number. Settings → About shows the
  data folder in monospace on one line, and the version only once.

### Fixed

- The close button above the terminal sits apart from the copy buttons and turns red on
  hover, so closing a live session by accident is less likely.
- Deleting a highlight set takes a second click on **Delete set**; one click could delete the
  whole set without warning. A double-click on the trash icon doesn't count as both clicks.

## [0.1.8] - 2026-11-11

### Added

- Minimap: the whole output in miniature on the terminal's right edge, like in VS Code, colored
  like the text so errors and warnings stand out. A box marks what's on screen; click or drag to
  scroll there. Turn it off in **Settings → Terminal**.
- Command rail: a short line at the left edge of the terminal for each command you entered.
  Hover one to see the command and when you ran it; click it to scroll back to that line,
  which lights up briefly. It sits in the terminal's margin, so the terminal keeps all its
  columns. Turn it off in **Settings → Terminal**.

### Removed

- The vault status row at the bottom of the sidebar; only Settings is there now. Lock and
  unlock the vault in Settings, or lock it with Ctrl+Shift+L.

## [0.1.7] - 2026-11-11

### Changed

- README screenshots retaken to match the current look: the slim session strip and the
  sidebar of hosts.

## [0.1.6] - 2026-11-11

### Added

- Portable use without the installer: README steps for the `.exe` (download, unblock, run), a
  "latest" download link for it (releases now also attach `Komando-x64.exe`), and step-by-step
  instructions for building Komando yourself on Windows.

### Changed

- `komando.exe` now includes the Visual C++ runtime, so it runs on PCs without the VC++
  Redistributable installed.

## [0.1.5] - 2026-11-11

### Changed

- README rewritten for people who want to know what Komando is: a headline, why-Komando
  summary, feature overview, install steps and FAQ. The detailed highlight rule format and
  the build and release notes moved to `docs/highlights.md` and `docs/development.md`.

## [0.1.4] - 2026-11-11

### Changed

- The bar above the terminal is gone, leaving more room for output. In its place, a slim
  line at the top left shows the connection state as a colored dot and `user@address:port`
  (hover the line for the state in words). Copy output, Copy as .txt and close are now small
  icons at the right of that line, with tooltips.

## [0.1.3] - 2026-11-11

### Added

- README download link that always points to the installer of the latest release. Releases
  now also attach the installer as `Komando-x64.msi` for that link.

## [0.1.2] - 2026-11-11

### Changed

- The sidebar lists every saved host and local shell instead of open sessions. Clicking one
  connects, or returns to its session if it's already connected. Live items are bright with a
  status dot; idle ones are dimmed.
- When a connection drops or you disconnect (×, Ctrl+Shift+W), the host goes idle but keeps
  its output; clicking it again reconnects in the same terminal. A second × discards the output.
- Ctrl+click (or the + on a row) opens another session on the same host, shown as a nested
  row. Ctrl+Shift+T now does the same for the current host.
- Local shells are listed at the top of the sidebar on their own and can also belong to a
  project. New installs no longer get a "Local" project.

## [0.1.1] - 2026-11-11

### Fixed

- Windows build: 0.1.0 did not compile on Windows because of the code that matches the Mica
  tint to the app theme.

## [0.1.0] - 2026-11-11

First version.

### Added

- Terminal built on gpui and alacritty_terminal: output is parsed off the UI thread and drawn
  at most once per frame, with selection, scrollback and bracketed paste.
- Embedded SSH client: password and key authentication (OpenSSH and PuTTY `.ppk`), host key
  trust on first connect, connections blocked when a host key changes, and keys trusted in
  `~/.ssh/known_hosts` recognized.
- Local PowerShell 7, Windows PowerShell and Command Prompt sessions.
- Projects and hosts with colors and icons; a host can belong to several projects and takes
  each project's color, user and password unless it sets its own.
- Vault encrypted with a master password (Argon2id + XChaCha20-Poly1305), an offer to save a
  typed password that worked (for the host or as the project password), and auto-lock.
- Output highlighting with rule sets in Tabby's format: import, export, and switching sets and
  single rules on or off. A 69-rule set for Linux and service logs is included.
- Copy a session's whole output as text, or as a `.txt` file on the clipboard.
- Settings page with Appearance, Terminal, Highlights, Security and About sections.
- Dark and light themes for the app and the terminal, set independently; dark by default.
- Background blur using Windows 11 Mica, with an intensity setting.
- Island layout, KOMANDO serif wordmark and KO app icon (window, taskbar, installer).
- MSI installer attached to GitHub releases by the release workflow.

[Unreleased]: https://github.com/R4cc/komando/compare/v1.0.1...HEAD
[1.0.1]: https://github.com/R4cc/komando/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/R4cc/komando/compare/v1.0.0-rc6...v1.0.0
[1.0.0-rc6]: https://github.com/R4cc/komando/compare/v1.0.0-rc5...v1.0.0-rc6
[1.0.0-rc5]: https://github.com/R4cc/komando/compare/v1.0.0-rc4...v1.0.0-rc5
[1.0.0-rc4]: https://github.com/R4cc/komando/compare/v1.0.0-rc3...v1.0.0-rc4
[1.0.0-rc3]: https://github.com/R4cc/komando/compare/v1.0.0-rc2...v1.0.0-rc3
[1.0.0-rc2]: https://github.com/R4cc/komando/compare/v1.0.0-rc1...v1.0.0-rc2
[1.0.0-rc1]: https://github.com/R4cc/komando/compare/v0.11.1...v1.0.0-rc1
[0.11.1]: https://github.com/R4cc/komando/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/R4cc/komando/compare/v0.10.8...v0.11.0
[0.10.8]: https://github.com/R4cc/komando/compare/v0.10.7...v0.10.8
[0.10.7]: https://github.com/R4cc/komando/compare/v0.10.6...v0.10.7
[0.10.6]: https://github.com/R4cc/komando/compare/v0.10.5...v0.10.6
[0.10.5]: https://github.com/R4cc/komando/compare/v0.10.4...v0.10.5
[0.10.4]: https://github.com/R4cc/komando/compare/v0.10.3...v0.10.4
[0.10.3]: https://github.com/R4cc/komando/compare/v0.10.2...v0.10.3
[0.10.2]: https://github.com/R4cc/komando/compare/v0.10.1...v0.10.2
[0.10.1]: https://github.com/R4cc/komando/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/R4cc/komando/compare/v0.9.11...v0.10.0
[0.9.11]: https://github.com/R4cc/komando/compare/v0.9.10...v0.9.11
[0.9.10]: https://github.com/R4cc/komando/compare/v0.9.9...v0.9.10
[0.9.9]: https://github.com/R4cc/komando/compare/v0.9.8...v0.9.9
[0.9.8]: https://github.com/R4cc/komando/compare/v0.9.7...v0.9.8
[0.9.7]: https://github.com/R4cc/komando/compare/v0.9.6...v0.9.7
[0.9.6]: https://github.com/R4cc/komando/compare/v0.9.5...v0.9.6
[0.9.5]: https://github.com/R4cc/komando/compare/v0.9.4...v0.9.5
[0.9.4]: https://github.com/R4cc/komando/compare/v0.9.3...v0.9.4
[0.9.3]: https://github.com/R4cc/komando/compare/v0.9.2...v0.9.3
[0.9.2]: https://github.com/R4cc/komando/compare/v0.9.1...v0.9.2
[0.9.1]: https://github.com/R4cc/komando/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/R4cc/komando/compare/v0.8.8...v0.9.0
[0.8.4]: https://github.com/R4cc/komando/compare/v0.8.3...v0.8.4
[0.8.0]: https://github.com/R4cc/komando/compare/v0.7.9...v0.8.0
[0.7.9]: https://github.com/R4cc/komando/compare/v0.7.8...v0.7.9
[0.7.8]: https://github.com/R4cc/komando/compare/v0.7.7...v0.7.8
[0.7.7]: https://github.com/R4cc/komando/compare/v0.7.6...v0.7.7
[0.7.6]: https://github.com/R4cc/komando/compare/v0.7.5...v0.7.6
[0.7.5]: https://github.com/R4cc/komando/compare/v0.7.4...v0.7.5
[0.7.4]: https://github.com/R4cc/komando/compare/v0.7.3...v0.7.4
[0.7.3]: https://github.com/R4cc/komando/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/R4cc/komando/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/R4cc/komando/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/R4cc/komando/compare/v0.6.6...v0.7.0
[0.6.6]: https://github.com/R4cc/komando/compare/v0.6.5...v0.6.6
[0.6.5]: https://github.com/R4cc/komando/compare/v0.6.4...v0.6.5
[0.6.4]: https://github.com/R4cc/komando/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/R4cc/komando/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/R4cc/komando/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/R4cc/komando/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/R4cc/komando/compare/v0.5.2...v0.6.0
[0.5.2]: https://github.com/R4cc/komando/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/R4cc/komando/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/R4cc/komando/compare/v0.4.4...v0.5.0
[0.4.4]: https://github.com/R4cc/komando/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/R4cc/komando/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/R4cc/komando/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/R4cc/komando/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/R4cc/komando/compare/v0.3.7...v0.4.0
[0.3.4]: https://github.com/R4cc/komando/compare/v0.3.3...v0.3.4
[0.3.0]: https://github.com/R4cc/komando/compare/v0.2.8...v0.3.0
[0.1.17]: https://github.com/R4cc/komando/compare/v0.1.16...v0.1.17
[0.1.16]: https://github.com/R4cc/komando/compare/v0.1.9...v0.1.16
[0.1.9]: https://github.com/R4cc/komando/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/R4cc/komando/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/R4cc/komando/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/R4cc/komando/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/R4cc/komando/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/R4cc/komando/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/R4cc/komando/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/R4cc/komando/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/R4cc/komando/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/R4cc/komando/releases/tag/v0.1.0
