---
status: accepted
---

# Telnet is a Session Type of a Host

Switches, routers, console servers, PDUs and lab gear that have no SSH, or have it switched off,
are still reached over Telnet. Every client Komando is compared with offers it (MobaXterm,
Termius, Tabby, Royal TS, mRemoteNG), and the MobaXterm and Tabby imports had to leave such
sessions behind.

Telnet is a fifth **Session Type** of a Host, after Terminal and Files and before the Remote
Desktops (ADR 0020): a **Telnet Session** is a terminal on the Host's address, at port 23 unless
the Host sets another. It is switched on in **Edit host… → Sessions** like the others, where its
port folds out under its row. A Host can offer Telnet alongside SSH (a switch being moved to SSH),
or only Telnet, and Telnet can be what a click on the Host opens.

## Decisions

- **Signed in at the device's own prompt.** Telnet has no sign-in of its own: the device asks for
  a user and a password in the terminal, in whatever words it uses. Komando types neither. The
  Host's user, Credential and SSH Agent are SSH's, and a Telnet Session leaves the Vault locked.
  Typing a saved password into whatever looks like a password prompt, over a connection anyone
  on the way can read, is not done silently.
- **Direct only.** A Telnet Session connects straight to the Host's address. It doesn't go
  through the Host's Jump Hosts, which are SSH's, and says so in its connection log when the Host
  has some. Startup Commands, Port Forwards, Agent Forwarding and Command History stay with the
  SSH terminal.
- **The usual options, as PuTTY asks for them.** Komando offers its window size (NAWS, sent
  again when the pane is resized) and terminal type (`XTERM-256COLOR`) and Suppress Go Ahead,
  asks the server to echo, and accepts 8-bit data (BINARY) when offered. Everything else is
  refused. Until the server says it echoes, Komando echoes typed characters itself, so a server
  that negotiates nothing still shows what is typed. Enter is sent as CR LF, Telnet's end of line,
  except in 8-bit mode, where a CR is a CR. No line mode: characters go as they are typed.
- **Send break.** A Telnet Session's tab menu sends Telnet's BRK, which console servers pass on
  to the device's serial line as a break.
- **Unencrypted, and said so.** The Sessions page says what Telnet is for and that it sends
  everything, passwords included, in the clear.

## Considered

- **Signing in with the Host's user and saved password**, answering `login:` and `Password:`
  prompts as SecureCRT and Royal TS can. Prompts differ by vendor (`Username:`, `User Name:`,
  `Password:`, `password:`) and a wrong match types a password where it is shown or logged. Could
  come later as explicit Startup Commands for Telnet, with a Credential the user picks.
- **Telnet through the Host's Jump Hosts**: a `direct-tcpip` channel from the last Jump Host to
  the device, as Remote Desktops tunnel through SSH. Useful for devices on a management network
  behind a bastion, but it needs the SSH Session's hop-by-hop sign-in without its shell. Left for
  later.
- **A separate Telnet Host**, as MobaXterm and Tabby have a Telnet session or profile. Rejected
  for the reasons ADR 0020 gives: the sidebar lists machines, and a Host's settings would be
  copied per protocol.

## Consequences

- `library.toml` moves to version 3 (`telnet`, `telnet_port`, `opens = "telnet"`) and `tabs.toml`
  to version 3 (Telnet tabs, restored like Terminal and Files tabs) under ADR 0019. Existing Hosts
  offer no Telnet.
- The MobaXterm and Tabby imports bring Telnet sessions and profiles over as Hosts that offer
  only Telnet, on the session's port, without a user. Project Files still carry no Session
  Types (ADR 0020): a shared Host that offers only Telnet arrives offering Terminal and Files.
