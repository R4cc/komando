---
status: accepted
---

# Typing shows before the server echoes it, as VS Code's local echo does

Over SSH the server draws everything typed at a shell prompt: a key goes to the server, the
shell there writes the character back, and only then does it appear. On a slow or distant link
every key shows a round trip late, which makes typing feel broken even when commands themselves
run fine. Nothing on this PC can make the round trip shorter. Komando already sends a key at once
(no Nagle delay) and keeps output floods from queuing ahead of the echo (`session::pace`), so the
only way to show a key sooner is to guess what the shell will draw.

**Predictive Echo** does that in SSH and Telnet Sessions. For the keys a line editor handles the
same way in bash, zsh, fish and PowerShell (characters, Backspace, Delete, Left and Right, and
moving by word with Ctrl+Left/Right or Alt+B/F), Komando works out what the shell will draw and
draws that over the terminal at once, dimmed. When the shell's echo arrives it replaces the
guess. A setting in **Settings → Terminal input** chooses **Off**, **Auto** (the default) or
**Always**.

## Decisions

- **Looks and behaves like VS Code's terminal.** Guesses are dimmed until confirmed. Auto
  shows them once the median echo of the last 24 keys takes 30 ms or more and stops below 15 ms,
  so a fast connection looks as it always did. Guesses are still made and checked in Auto when
  they aren't shown, to measure the echo. Unconfirmed guesses are dropped after 500 ms, or half
  again the slowest echo seen if that is longer.
- **Drawn over the grid, never into it.** The terminal only ever holds what the server sent.
  Copying, search, Command Marks and the Command History never see a guess, and a wrong guess
  can't leave anything behind. VS Code writes guesses into its buffer and rolls them back with
  escape sequences, matched against the server's output stream. Komando compares the screen
  instead. Each key's guess is the whole row and cursor as they should be once the shell has
  handled the key. When output arrives, the newest guess the row now matches is as far as the
  shell has got. A row that matches no guess means the guesses were wrong, and all of them go.
- **Nothing shows until the shell has proved it echoes.** The first key on a line, and the first
  after a key that can't be guessed (Enter, Tab, Up, Ctrl+U…), is not drawn until its echo
  comes; after that, typing on the line shows at once. A password question echoes nothing, so
  nothing typed into one ever shows, even one Komando doesn't recognize as such. Ones it does
  recognize (`password_prompt`) aren't guessed at all.
- **After a key that can't be guessed, nothing is guessed until its effect shows.** Tab may
  complete anything, and Up recalls another command. Guessing from the old screen would be wrong.
- **Only where it can be right.** Guesses never go left of where typing started on the row (into
  the prompt) nor right of the typed text. Editing inside the line shifts the rest of it, as
  readline does, but only when nothing else follows on the row (zsh's right prompt would move
  too). The last column, wide characters and lines that wrap onto the next row are left to the
  shell. So are full-screen programs, programs whose title names vim, vi, nano or tmux, and a
  pager's `:` prompt.
- **SSH and Telnet Sessions only.** Local shells and serial consoles echo at once. A Telnet
  server that doesn't echo gets Komando's own echo (ADR 0022), which confirms guesses at once, so
  Auto never shows them there.

## Considered

- **mosh's approach**, which knows from its own protocol when the server has processed a key and
  can call a guess wrong at that moment. SSH has no such acknowledgment. Komando judges guesses
  by what the screen shows, and lets ones the server never echoes time out.
- **Guessing Enter** (the cursor moving to the next line), as VS Code does. A command's output
  follows at once anyway, and typing ahead while it runs lands wherever the program leaves the
  cursor. Enter is left to the shell.
- **Home, End, Ctrl+A and Ctrl+E.** Where the shell's line starts isn't known once a command
  has been recalled or the cursor moved into the prompt's text. They are left to the shell.
- **A setting per Host.** Not needed yet: Auto turns itself on only where the echo is slow.

## Consequences

- `settings.toml` gains `predictive_echo` (`off`, `auto`, `always`). It is a new optional field,
  so its version stays as it is (ADR 0019).
- Over a fast link nothing changes in Auto. Over a slow one, the first key of each line still
  shows a round trip late. The rest show at once, dimmed until the shell confirms them.
- A shell that draws a line differently from what was guessed shows the guess dimmed until its
  output arrives, then its own drawing. Each wrong guess counts against accuracy. If 30% or fewer
  of the last 24 guesses were right, Auto stops showing them.
