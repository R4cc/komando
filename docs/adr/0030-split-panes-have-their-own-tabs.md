---
status: accepted
---

# Each pane of a Split View has its own row of tabs

ADR 0020 put a Host's Sessions in the title bar as tabs: the shown Host's, one row. In a Split
View that row showed the tabs of whichever pane had the keyboard, so a click into the other pane
swapped the whole row to another Host, and nothing said which pane it belonged to. A click on a
tab of the row also ended the split, showing that Session alone. The row's meaning changed with
something that couldn't be seen.

Now, in a Split View, each pane has its own row over it, as VS Code's editor groups do: the
item's icon and name, its tabs and +, then the shown Session's state and actions (Disconnect,
Reconnect, forwards, a desktop's buttons). The title bar keeps only Close split view. Outside a
split, nothing changes: the title bar has the shown Session's row, as before.

## Decisions

- **A pane's tabs change that pane.** Showing another Session of the focused pane's item (a tab,
  Ctrl+Tab, + or Ctrl+Shift+E) puts it in that pane's place and keeps the split. The Session it
  replaced stays open as a tab. A tab whose Session is in the other pane gives that pane the
  keyboard. This is decided in `Sessions::activate`, so every way of showing a Session follows it.
- **What is done in a row is done in its pane.** A click on a tab, the + or the "+N" chip first
  gives that pane the keyboard. The row's controls take the press from the pane (they do in the
  title bar so the window isn't dragged), so the row does this itself.
- **The focused pane's row is the clear one.** The other's is drawn at 60% opacity, and its shown
  tab has the quieter background a tab beside the shown one has. Only opacity changes, so
  nothing moves as the keyboard goes from pane to pane.
- **The sidebar is unchanged.** A click on another item shows it alone, and the split comes back
  when either of its Sessions is shown again.

## Considered

- **One row, halved under the panes.** No height lost, but each half would need its own name,
  state and actions beside the window buttons, and the tabs would drop to icons most of the time.
- **One row naming its pane**, with the focused pane outlined in the Project's color. It explains
  the switch instead of removing it.

## Consequences

- In a split, each pane is 36 px shorter. The divider's line starts below the rows.
- Each row is measured and overflows on its own: the title bar's and each pane's keep their own
  "+N" panel, which opens below its row, as does the + menu.
