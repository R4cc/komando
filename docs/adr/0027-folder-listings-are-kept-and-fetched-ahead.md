---
status: accepted
---

# Folder listings are kept, and subfolders are listed ahead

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
- **Subfolders are listed ahead over SFTP.** Once a folder is shown, the first 20 subfolders in
  the order shown are listed, two at a time, unless they are kept already. Going elsewhere stops
  this before its next request.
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

## Never in the way

- The server answers the requests on an SFTP channel in turn, so a listing the user asks for waits
  behind those already sent. Two at a time keeps that to two folders' requests at most, and going
  elsewhere stops the listing ahead between two of its requests (a large folder is read in many).
  Listing ahead starts only after the user's listing has arrived.
- Transfers have an SFTP channel of their own (`PacedChannel`), so they don't queue behind
  listings; even so, nothing is listed ahead while a transfer runs, to leave the link to it.
- **Not over FTP.** Each FTP listing needs a data connection of its own, which costs more than
  what it saves, and FTP servers often limit connections per user.

## Considered

- **Keeping listings on disk**, across sessions. Old listings of another day mislead more than
  they help, and the folder names of a server would sit on this PC unencrypted.
- **Showing kept listings without asking the server again** for a while. Changes made by others
  (a log rotated, a deploy) would then stay hidden until a manual refresh.
- **Listing every subfolder ahead.** A folder with hundreds of subfolders would send hundreds of
  listings across a slow link for the few the user opens.

## Consequences

- No setting: it only ever shows the server's listing sooner.
- A folder opened while another listing is on its way may show its kept listing while the first
  arrives; the newest request wins, as before.
