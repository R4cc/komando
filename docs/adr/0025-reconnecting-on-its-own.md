---
status: accepted
---

# A lost connection is noticed sooner, and connects again on its own

On an unreliable link (a train, a hotel's Wi-Fi, a VPN that renegotiates) an SSH Session's
connection can die without either side saying so. Until now nothing in the terminal hinted at it:
typing simply showed nothing. The shell's connection was given up only after russh's keepalive
questions went unanswered for two and a half minutes (30 s, four times), and then the Session
waited for Enter to reconnect. The latency indicator in the title bar already knew within seconds
that the server had stopped replying, but only its tooltip said so.

Now three things happen:

- **A banner says the server is silent.** While a connected SSH Session's Host (the last hop)
  has left a latency ping unanswered for 5 s or more, the top of the terminal says "No reply from
  the server for N s", counting up each second. It goes as soon as a reply comes. It is built on
  the latency samples the view already gets: each overdue sample now carries when its ping went
  out (`HopLatency::waiting_since`).
- **A dead shell link is given up in 45 s.** The shell's connection asks every 15 s whether the
  server is still there while nothing arrives, and drops once two questions went unanswered for
  another interval: 45 s of silence. Any packet from the server starts the count again, and TCP
  retransmits lost packets within seconds, so a slow link that is alive keeps its connection;
  only a stall of over half a minute in both directions ends it. 15 s is also short enough to
  keep NATs and firewalls on the way from forgetting an idle connection. Files Sessions keep
  20 s × 3 (80 s): their link is idle for long stretches and nobody watches it as a shell is
  watched.
- **A connection that was lost connects again by itself**, in place, keeping the output, as
  Enter has always done. The first try comes after 1 s, then 2, 4, 8, 16 and every 30 s, for up
  to 10 minutes after the drop. The top of the terminal counts down to the next try, with
  **Reconnect now** (or Enter) and **Stop**. Settings → General → **Reconnect automatically**
  switches it off; it is on by default.

## What counts as lost

Only a connection that was **lost** is retried, never one that was ended or refused. The backends
say which, with a type rather than by the wording of the reason:

- **Lost** (`session::Lost`, or a transport error from the network or from russh, see
  `session::is_lost`): no answer in time (connecting, signing in, opening the shell, keepalives),
  the connection refused, reset or dropped, the server sending a disconnect, a Jump Host unable
  to reach the Host (`ConnectFailed`: the Host is down or restarting). The backend sends
  `SessionEvent::Lost` just before `Status::Disconnected`.
- **Not lost**: closed or replaced in Komando, the shell exiting (with or without a code), the
  server closing the shell's channel, a refused shell, and everything that needs the user: a
  failed or canceled sign-in, a Host Key that changed or wasn't trusted, a revoked key.

Anything Komando can't place counts as not lost. A wrong guess costs the user an Enter, where the
other way round it would retry a refusal for ten minutes.

The trying applies to a Session whose shell was open when the connection went (it was connected),
and goes on through attempts that fail the same way. It stops for good when:

- an attempt connects;
- an attempt fails in a way that is not lost: it needs the user, who gets the question or the
  reason as before (an attempt that asks for a password or a Host Key waits for the answer);
- the attempt would need the Vault unlocked: nobody may be there to unlock it, and the question
  would pop up out of nowhere. Enter still reconnects, asking first;
- the user presses **Stop**, closes or disconnects the Session, or switches the setting off;
- ten minutes have passed since the drop.

Each automatic attempt erases the lines the attempts before it wrote, so minutes of retrying leave
the output as it was. Once one signs in, the output says for good when the connection dropped and
when it came back, as a manual reconnect does.

## Considered

- **Matching reasons as text** (`TIMED_OUT`, "Remote shell exited with code"). The reasons are
  for people and change with wording; a type says what happened. Status texts stay as they were.
- **Retrying forever.** A link that hasn't come back in ten minutes is down for longer than a
  blip. Retrying past that only keeps a background connection attempt going until the user is
  back, who can press Enter.
- **Shorter keepalives (5 s × 3).** Detects in 20 s, but a slow link that stalls for a quarter of
  a minute (a mobile handover, a congested uplink) would lose its shell, and the reconnect would
  then lose the programs running in it. 45 s is the shortest that still rides those out.
- **Reconnecting Files Sessions too.** Their browser already reconnects for a transfer, and
  without a shell nothing is lost by waiting for the user. Left as it is.
- **Reattaching tmux or screen after reconnecting.** Out of scope: a new connection is a new shell.

## Consequences

- `settings.toml` gains `auto_reconnect` (default on). A new optional field: its version stays as
  it is (ADR 0019).
- Startup Commands run again after an automatic reconnect, as after a manual one.
- Telnet Sessions are retried the same way, but have no keepalives or latency pings: a dead link
  there is noticed when something is typed.
- A connection that drops without the server closing the shell's channel now ends with the
  reason russh gave ("The server stopped answering.", "The connection dropped: …") instead of
  "Connection closed.".
