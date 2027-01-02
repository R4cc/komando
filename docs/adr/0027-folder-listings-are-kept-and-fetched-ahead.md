---
status: accepted
---

# Folder listings are kept, and only folders on screen are listed

_Changed in January 2027: subfolders were listed ahead at first. See "Only what the user can see"._

Opening a folder in the File Browser always waited for the server. Over a slow link or through
Jump Hosts that is a few round trips each time (resolving the path, reading its attributes,
reading the folder, looking up where symlinks lead), so going back to a folder seen a moment ago,
or into a subfolder, felt as slow as the first time.

Each File Browser now keeps the listings of the folders it has listed, in memory, for as long as
its Files or FTP Session exists.

- **A folder listed before shows at once** as it was, while it is listed again in the background;
  the server's listing replaces it when it arrives. The selection is kept where its items still
  exist, the scroll stays, and an item to select (the folder just left, a new folder) is selected
  once it shows. The footer's indicator works until the fresh listing is in. A refresh (F5, or
  after an operation) always waits for the server, as before.
- **What Komando changes is forgotten.** Creating a folder, renaming, moving, deleting and
  uploading forget the listing of the folder the item is in, and for a folder its own listing and
  everything below it, as soon as they start and again when they end; a finished transfer forgets
  the folders it changed. Those folders are listed afresh when opened, so they never show what
  Komando knows is gone.
- **Bounded.** At most 256 folders and 200,000 items in all are kept; the folders used longest
  ago go first. A folder with more than 50,000 items isn't kept. Signing in to another server
  (the Host was edited) forgets everything.

## Why it is safe to show

A kept listing is only shown until the server's own replaces it, a moment later. Changes made on
the server by others show then, as they would have before. Every action goes to the server with
the paths the user picked, and the server says if one is gone. Changes Komando makes itself are
never shown stale (above).

## Only what the user can see

Servers may record what is asked of them, and some of Komando's users work on hosts where that is
reviewed. Requests nobody made on purpose show up there, and a run of them looks like someone
looking around. So Komando asks a server only about a folder that is on screen:

- **Nothing is listed ahead.** A subfolder is listed when the user opens it. Komando used to list
  the first 20 of each folder shown, two at a time; a folder opened for the first time now takes its
  round trips again.
- **A folder is listed again by itself only while it is drawn.** After a transfer into it or a
  reconnect, one in a hidden tab or a minimized window waits until it is on screen again.
- **Moving from the terminal's connection to the Session's own (ADR 0028) lists nothing again.** It
  is the same server, as the same user, a moment later.
- **`id` runs with the first folder listed**, not when SFTP starts: it is what the file permissions
  shown are worked out from. What it said is kept in memory for an hour for that server and user, so
  reconnecting or opening Files again doesn't run it again. A server that runs no commands isn't asked
  again in that time either.

## Considered

- **Keeping listings on disk**, across sessions. Old listings of another day mislead more than
  they help, and the folder names of a server would sit on this PC unencrypted.
- **Showing kept listings without asking the server again** for a while. Changes made by others
  (a log rotated, a deploy) would then stay hidden until a manual refresh.
- **A setting for listing ahead.** Whoever needs it off would have to know that it exists.

## Consequences

- No setting: it only ever shows the server's listing sooner.
- A folder opened while another listing is on its way may show its kept listing while the first
  arrives; the newest request wins, as before.
