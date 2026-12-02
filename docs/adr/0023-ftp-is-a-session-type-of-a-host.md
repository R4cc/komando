---
status: accepted
---

# FTP is a Session Type of a Host

NAS boxes, shared web hosting, cameras, printers and much industrial gear offer their files over
FTP or FTPS and have no SFTP. MobaXterm, Termius, Royal TS and mRemoteNG all offer FTP, and
Komando users kept a second client for those servers.

FTP is a sixth **Session Type** of a Host (ADR 0020), after Telnet and before the Remote
Desktops: an **FTP Session** browses the Host's FTP server in the same File Browser a Files
Session uses, at port 21 unless the Host sets another. It is switched on in **Edit host… →
Sessions**, where its account, port, password and TLS fold out under its row. A Host can offer
FTP beside SSH (a web server whose hosting company also gives FTP), or only FTP (a NAS box), and
FTP can be what a click on the Host opens.

## Decisions

- **TLS required unless switched off.** The Session connects with explicit FTPS: plain TCP to the
  port, then `AUTH TLS` before anything else is sent. A server that refuses `AUTH TLS` is refused,
  and the message says how to connect anyway: switch off **Require TLS** for the Host. With it off,
  the Session speaks plain FTP and its connection log warns that the password and files cross the
  network unencrypted. Data connections are protected too (`PROT P`). Implicit FTPS (port 990) is
  not offered; servers that still have it nearly always offer explicit FTPS too.
- **Certificates trusted on first use.** A certificate a certificate authority vouches for, from
  Mozilla's list or the system's (which includes a company's own), is accepted, as a browser
  would. Most FTP servers that matter here are NAS boxes and appliances with self-signed
  certificates, so a certificate nothing vouches for is shown with its SHA-256 fingerprint, and
  once the user trusts it, it is pinned for that `address:port`. It is kept in `ftp_certificates` in
  the data folder, one line per server as RDP's certificates are. A changed certificate is shown
  as changed, with its old fingerprint, and the trust button is marked dangerous. The check
  happens in the TLS handshake, before the user name is sent.
- **An account of its own.** The FTP user and password are the Host's FTP settings, not its SSH
  user or Credential, nor the Project's: an FTP account on a hosting company's or a NAS box's
  server is rarely the SSH account. A user left empty is asked when connecting, and so is a
  password not saved in the Vault. What was asked can be remembered from the question (Remember),
  as a Terminal's are. `anonymous` and `ftp` sign in without a password. A refused sign-in asks
  again, saying why, on a new connection, since many servers close the connection after a wrong
  password.
- **The Session signs in; the browser uses its sign-in.** The FTP Session's terminal shows the
  connection log until it has signed in: where it connects, the certificate, the sign-in. Then
  its tab shows the File Browser, which gets the signed-in server. FTP allows one transfer per
  connection, so the browser opens up to four connections with the same sign-in for listings and
  transfers in parallel. When a server refuses more connections than it has open, the browser
  makes do with those. A connection that waited more than 15 seconds is checked with `NOOP` before
  reuse.
- **MLSD where the server has it, LIST where it doesn't.** `MLSD` and `MLST` (RFC 3659) give
  exact types, sizes, times and permissions; older servers get `LIST -a`, read as Unix or
  Windows listings. A link from `LIST` is followed by trying to enter it.
- **The operations SFTP's browser has.** Uploads go to a hidden `.name.komando-part` and are
  renamed when complete, so a canceled or failed upload leaves no half-written file under the
  real name. FTP has no copy command: copying on the server downloads to this computer and
  uploads again, which the browser shows as a transfer.
- **Direct only.** As with Telnet (ADR 0022), the Session connects straight to the Host's address
  and says so in its log when the Host has Jump Hosts. FTP's separate data connections make
  tunneling it through SSH a project of its own.

## Considered

- **FTP as the Files Session's fallback** when a server has no SFTP, with the same tab. That
  would try SSH first on every open and use the SSH account for a server whose FTP account
  differs. A Session Type of its own keeps the settings and the tab apart.
- **Plain FTP by default**, as most clients have it, with TLS as an option. Rejected: the password
  would cross the network in the clear the first time a user tries a server, without them choosing
  that. Turning TLS off is one switch away, and the refusal says where.
- **Trusting the system's authorities only**, as FileZilla once did. Nearly every NAS box would
  then be refused with no way in. Trust on first use matches how SSH Host Keys and RDP
  certificates are treated already.
- **FTP through the Host's Jump Hosts**, with passive data connections tunneled through SSH.
  Possible for passive mode, but each data connection is a new `direct-tcpip` channel to an
  address the server names. Left for later.

## Consequences

- `library.toml` version 3 (ADR 0019), not yet released with Telnet, also carries `ftp` and
  `[hosts.ftp_server]` (`port`, `user`, `credential`, `tls`), and `opens = "ftp"`; `tabs.toml`
  version 3 carries FTP tabs. Existing Hosts offer no FTP.
- The FTP password is a Credential in the Vault, listed under the Host as its FTP password, and
  forgotten with it.
- The MobaXterm import brings FTP sessions over as Hosts that offer only FTP, with the session's
  port and user. MobaXterm's encryption setting isn't read, so imported servers require TLS and
  the import says so. Project Files carry no Session Types (ADR 0020).
- New dependencies: `suppaftp` on tokio with rustls, and `rustls-native-certs` and
  `webpki-roots` for the authorities.
