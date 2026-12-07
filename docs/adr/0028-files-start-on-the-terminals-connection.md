---
status: accepted
---

# A Files Session starts on its Host's terminal's connection

A Files Session signs in on a connection of its own (the GLOSSARY's Files Session), so it works
on servers that allow SFTP only and outlives the terminal. Opening it for a Host whose SSH
terminal is already connected still meant a second key exchange and sign-in: through Jump Hosts
and across a slow link, several seconds of the connection log before any file showed, and a
second hardware key touch or one-time code where those are used.

Now, when a Files Session starts connecting and the same Host (same Project) has an SSH Session
that is connected, the File Browser opens an SFTP channel on that terminal's connection
(`InputSink::open_sftp`, as "Terminal here" and the terminal's own SFTP use) and browses on it at
once. The Files Session's own connection signs in alongside, exactly as before; once its SFTP is
up, the browser moves to it and lists the folder shown again. From then on the Files Session
needs nothing of the terminal's: closing the terminal, or losing its connection, leaves the files
as they are.

- **Only where it leads to the same place, as the same users.** The Files Session's route
  (every hop's `user@address:port`, the Jump Hosts included) is worked out from the Host's saved
  settings before connecting, and the terminal's SFTP channel says which route it signed in along
  (`sftp::Endpoint::route`). They must match. A terminal signed in as another user (one typed
  when asked), or along another way (the Host was edited since), is not used: its files are not
  necessarily the ones the Files Session would show. If a hop's user isn't saved, the route isn't
  known before signing in, and the Files Session simply waits for its own connection.
- **The own connection is still made.** It keeps working on servers that allow SFTP only, and
  the Files Session never depends on another Session's lifetime for longer than a sign-in. Its
  questions (a Host Key, a password) still come up over the window, while the files show behind.
  If it fails, the Files Session ends with its reason, as before, and stops browsing on the
  terminal's channel.
- **Nothing changes when it can't be done.** No connected terminal, a terminal on a server
  without SFTP, a channel that doesn't open, or a Files Session that connected first: the Files
  Session shows its connection log until it is connected, as before.

## Considered

- **Sharing the terminal's connection for good**, with no connection of its own. The quickest,
  and one sign-in fewer for the server, but the files would go when the terminal is closed or
  reconnects, and a Files Session would behave differently depending on what else is open.
- **Waiting for the terminal's sign-in too**, when the terminal is still connecting. The own
  connection is no slower than the terminal's would then be; only an already connected terminal
  saves time.

## Consequences

- A transfer started before the move keeps running on the terminal's connection until it ends;
  closing the terminal meanwhile stops it, as when any transfer's connection drops: a download
  is retried on the Files Session's own connection, an upload says to start it again.
- A dialog open when the browser moves (replace, delete) stays open: it is about the same
  server's files.
- For a moment the server has two SFTP subsystems open for the same user; they end when the
  move is done.
