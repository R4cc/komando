---
status: accepted
---

# Outdated SSH algorithms are asked about, once per server

Old switches, UPS cards and controllers often support only algorithms that are no longer considered
safe: key exchange and signatures with SHA-1, a 1024-bit group, or ciphers in CBC mode. Komando
used to offer them to every server, last in the list. That made these devices work without a word,
but nobody could tell which connections relied on them, and no setting or policy turned them off.

Komando now leaves them out: SHA-1 key exchange, CBC, HMAC-SHA1, and `ssh-rsa` host keys that sign
with SHA-1 (`src/session/outdated.rs`). When a server has nothing newer, the connection fails before
anything secret is sent. Komando then asks whether to connect anyway, names what the server offers, and
remembers a yes for that address and port.

- **Asked rather than refused.** Most of these devices can't be updated by the person who has to
  manage them, and a refusal would send them to another client that doesn't say anything.
- **Asked rather than a setting.** A switch for everything would stay on after the first old device,
  for all the servers that don't need it.
- **Remembered per server**, in `outdated_ssh_servers` in the data folder, not on the Host: the same
  device can be a Jump Host of several. **Settings → Security & privacy** forgets them all.
- **Host keys stay checked** as on any other connection.
- **RSA user keys still sign with SHA-1** for a server that doesn't say it knows better, without a
  question. The signature is only good for this one connection, and OpenSSH before 7.2 needs it.
- **The policy `DisableOutdatedSsh`** refuses all of it, SHA-1 signatures of user keys included.

## Consequences

- The first connection to such a server after updating Komando asks, also for saved Hosts.
- Such a server is connected to twice the first time: the failed negotiation says what it supports.
