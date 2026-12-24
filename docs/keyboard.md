# Keyboard shortcuts

Most app shortcuts use <kbd>Ctrl</kbd>+<kbd>Shift</kbd>, so plain <kbd>Ctrl</kbd> keys (Ctrl+W,
Ctrl+R, …) still reach the shell on your server. The exceptions are Ctrl+Tab for switching
between a host's tabs and Ctrl+, for Settings.

## All shortcuts

| Action | Keys |
|---|---|
| Quick connect | Ctrl+Shift+K |
| New window | Ctrl+Shift+N |
| Another session on the current host | Ctrl+Shift+T |
| Disconnect (keeps the output); again to discard it | Ctrl+Shift+W |
| Next / previous tab of the host | Ctrl+Tab / Ctrl+Shift+Tab |
| Copy / paste | Ctrl+Shift+C / Ctrl+Shift+V |
| Copy the whole output as text / as a .txt file | Ctrl+Shift+A / Ctrl+Shift+S |
| Search the output; then older / newer match | Ctrl+Shift+F; Enter or ↑ / Shift+Enter or ↓ |
| Search: match case / regular expression | Alt+C / Alt+R |
| Scroll the output a page up / down | Shift+PageUp / Shift+PageDown |
| The host's files / back to its terminal | Ctrl+Shift+E |
| Show / hide the sidebar | Ctrl+Shift+B |
| Lock the vault | Ctrl+Shift+L |
| Presentation mode on / off | Ctrl+Shift+P |
| Settings | Ctrl+, |

### Sidebar

Press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> to move into the sidebar and <kbd>Esc</kbd> to
go back to the session.

| Action | Keys |
|---|---|
| Move; fold or unfold a project | ↑ / ↓; ← / → |
| First / last row | Home / End |
| Connect; another session | Enter; Ctrl+Enter |
| Edit the host or project | F2 |
| Disconnect the session (delete an idle host or a project) | Delete |
| Delete the host | Shift+Delete |
| The row's menu | Shift+F10 or the Menu key |

### Quick connect

<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd>, type a few letters, pick with <kbd>↑</kbd>/<kbd>↓</kbd>
and press Enter, or Ctrl+Enter to open another session on that host.

## macOS

The same Ctrl+Shift shortcuts work, and so do the usual Cmd shortcuts:

| Action | Keys |
|---|---|
| Copy / paste in the terminal | Cmd+C / Cmd+V |
| Search | Cmd+F |
| Open / close a session | Cmd+T / Cmd+W |
| Settings | Cmd+, |
| Quit | Cmd+Q |

Option types characters such as @ and |. **Settings → Terminal input** can make it the Meta key
instead. In a remote desktop, Cmd is sent as Ctrl.

## Selecting output with the keyboard

**Settings → Terminal input → Select output with the keyboard** is off by default. When it's on:

| Action | Keys |
|---|---|
| Select the current command; again to select all output | Ctrl+A |
| Select all output (instead of copying it) | Ctrl+Shift+A |
| Select characters | Shift+arrows |
| Select words | Ctrl+Shift+Left / Right |
| Select to the start or end of the line | Shift+Home / End |
| Select to the start or end of the output | Ctrl+Shift+Home / End |
| Copy the selection | Ctrl+Shift+C |
| Clear the selection | Esc |

With an unrecognized or empty prompt, Ctrl+A selects all output right away. Selecting text never
edits the shell's command line, and full-screen programs such as `vim` keep their own keys.

**Settings → Terminal** also sets the cursor's shape and blinking. A blinking line is the default.
