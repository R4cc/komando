---
status: accepted
---

# Every Window shares the sidebar and the Sessions

Komando had one main window. Only a Remote Desktop could leave it, into a window of its own
with a different title bar and a toolbar under it. That window's ✕ took the desktop back to
the main window rather than closing it, which nothing explained. Terminals and Files couldn't
go to a second monitor at all.

Now any number of Windows can be open, and all of them are alike, as in Zen and Arc. Each
Window has the whole sidebar and every open Session's tabs. Each shows the Sessions it chooses,
with its own Split View, dialogs and Settings page. A new Window opens with Ctrl+Shift+N (Cmd+N
on macOS) or from the ☰ menu. A Session moves to another Window in three ways:

- dragging its tab or sidebar row out and letting go over another Window;
- letting go outside every Window, which opens a new one there;
- choosing "Move to new window" from the tab's menu.

## Decisions

- **Shared, not owned.** A Session belongs to no Window. Closing a Window ends nothing; its
  Sessions stay in every other Window's sidebar and tabs. Arc tried giving each window its own
  tabs in 2023 and went back within three months: people closed a window without knowing
  another Space's tabs went with it, and couldn't find tabs across windows.
- **Drawn in one Window at a time.** A Session is drawn in the last Window that showed it.
  Another Window that has it selected shows "Shown in another window" with **Show here** and
  **Go to window**, as Zen shows a dimmed page. Drawing a terminal in two Windows at once was
  ruled out: a terminal has one size, which two Windows would fight over, and which Window
  takes the typing would be unclear. When the Window drawing a Session stops showing it,
  another Window that has it selected draws it.
- **One Workspace draws every Window.** Its per-window state (what the Window shows, its split,
  sidebar, dialogs, menus and toasts) is swapped in by `enter` before anything runs for a
  Window: a render, a mouse event (a capture-phase listener at each Window's root), a keystroke
  (an app keystroke interceptor, since actions run before key listeners) and any callback bound
  to a Window. Splitting the Workspace into shared state plus a view per Window would have meant
  rewriting nearly every one of its methods; swapping keeps them unchanged. A callback without a
  Window must not touch per-window state. The Session views (terminal, files, desktop) bind
  their focus and events to the Window that draws them, and move when it changes.
- **The last Window is the app.** Closing it does what closing the main window did: Komando
  quits, or goes to the notification area on Windows when that is switched on. Close to tray
  applies only while one Window is open.
- **Restore tabs on start reopens every Window** at its last place with the Session it showed.
  Remote Desktops and Serial Sessions are still not reopened.

## Considered

- **A Window per Project**, each owning the Sessions opened in it: closest to opening another
  terminal app, but it is the model Arc reverted.
- **Pop-out windows for every Session type**, without a sidebar: the smallest change, but a
  Session popped out couldn't open another, and there would still be two kinds of window.

## Consequences

- ADR 0012's window of its own for a Remote Desktop is gone, along with its "Back to Komando"
  button. A desktop moves between Windows like any other Session.
- Settings → Appearance and the other Settings pages edit the same fields in every Window; two
  Windows on Settings show one set of fields.
- Presentation mode's larger font applies to every terminal while any Window presents, since
  the terminals share one font.
