# russh 0.65.4, patched for Komando

This is russh 0.65.4 from crates.io with the changes below, built against older versions of three of
its dependencies (see below), used through `[patch.crates-io]` in Komando's `Cargo.toml`. `komando.patch` holds the changes as a diff against the published crate.
`LICENSE.txt` is upstream's Apache 2.0 license from the `v0.65.1` tag, which the published crate
leaves out.

## The change: a receive window per channel

russh keeps every channel's receive window topped up to one size for the whole connection,
`Config::window_size`. Komando needs two sizes on one connection:

- SFTP channels want a large window (8 MiB): a download can't go faster than one window per
  round trip, and SFTP paces its own requests (`src/sftp/flow.rs`).
- The shell channel wants a window that fits the link: whatever the server has sent but Komando
  has not shown still scrolls past after Ctrl+C, and a key's echo waits behind it. Komando sizes
  it from the delay SSH pings see (`src/session/pace.rs`).

The patch adds, on the client side only:

- `ChannelParams::window_target`: a window of the channel's own, used instead of
  `Config::window_size` when the channel's window is topped up, and a `TopUp` saying when.
  `TopUp::Eighth` tops it up once an eighth of it (at least one packet's worth) is used, rather
  than half, so the server keeps close to all of it in flight: the window is sized to what the
  link needs, and swinging between half and all of it would leave a slow link idle.
  `TopUp::Half` tops it up once half is used, as russh does `Config::window_size`: on a link
  whose round trip is short, half the window still covers it, and keeping all of it in flight
  only lengthens the queue (on Windows, against a server on the same PC, it stalled output).
- `Handle::channel_open_session_with_window(window)`: opens a session channel with that window
  from the start, topped up by `TopUp::Eighth`, so the server never gets the connection's large
  window for it.
- `Handle::set_channel_window(id, window, top_up)`: changes both later. A larger window is
  granted at once; a smaller one takes effect as the server uses up what it was already allowed,
  since an SSH window can't be taken back.

Channels opened any other way, and the server side, behave exactly as in russh 0.65.4.

The change touches six files under `src/` (`lib_inner.rs`, `session.rs`, `client/mod.rs`,
`client/session.rs`, `client/encrypted.rs`, `server/encrypted.rs`; about 120 lines, most of
them two new methods, the `TopUp` enum and the plumbing to reach them, plus comments; the new
items are marked `Komando patch`, the other changed lines only add `window_target: None`). Apart from the dependency versions below, everything else here is the published crate as it is,
with `Cargo.lock` and the registry's bookkeeping files left out.

## Older rsa, pkcs1 and ssh-key

russh 0.65.4 asks for `rsa` 0.10 and `pkcs1` 0.8 (their releases) and `ssh-key` 0.7.0-rc.12. IronRDP
0.12 pins `picky` 7.0.0-rc.26, which pins `rsa` 0.10.0-rc.18, and Cargo can't build two versions
of `rsa` 0.10 into one program. So `Cargo.toml` here keeps the versions russh 0.65.1 asked for:
`rsa` 0.10.0-rc.18, `pkcs1` 0.8.0-rc.4 and `ssh-key` 0.7.0-rc.11. With them three lines in
`src/keys/format/` use the release candidates' names again (`RsaPrivateKey` for `PrivateKey`
and `RsaPrivateKeyRef`), as in 0.65.1. To preserve `ssh-key` 0.7.0-rc.12's `draft-ietf-sshm-cert`
§2.1.1 check while held on rc.11, `src/keys/key.rs` and `src/cert.rs` explicitly reject any
certificate whose CA signature key is itself a certificate (`reject_certificate_ca`).
Every fix in russh's own code from 0.65.2 to 0.65.4 is kept.

`src/keys/known_hosts.rs` also splits entries on arbitrary whitespace, skips comments, `@marker`
lines, and malformed lines instead of aborting the whole scan, matches hostnames ASCII
case-insensitively with OpenSSH `*`/`?`/`!` patterns, and exposes `match_known_host_entry` so
Komando can replace a host's key without deleting sibling hostnames sharing a line.

Once IronRDP depends on the `rsa` release, take russh's own `Cargo.toml` and `src/keys/` again.

## The change: taking a message without waiting, and stack packet-length probes

`Channel::try_wait` and `ChannelReadHalf::try_wait` return the next `ChannelMsg` if one has
already arrived, and `None` otherwise, where `wait` would wait (`tokio`'s `try_recv` on the
same queue). Komando's shell loop uses it to parse all the output that is already waiting in
one go, under one lock of the terminal and with one Wakeup, instead of one message at a time
(`src/session/ssh.rs`, `BATCH`). That made `throughput_colored_log_lines_over_ssh` about 7%
faster (0.442 s to 0.410 s, Windows 11, Ryzen 7 9800X3D).

`cipher::read` (`src/cipher/mod.rs`) reads the 4- or 16-byte packet-length probe into a 16-byte
stack array instead of allocating a `Vec<u8>` on the heap for every incoming SSH packet.

## The change: batching stops while signing in

The client handles up to 8 buffered packets before it flushes. The flush also finishes the step
from "signed in" to the open connection, so a server that sent a lot right behind its sign-in
answer reached a state russh doesn't expect, and the connection dropped. A batch now ends
unless the connection is `EncryptedState::Authenticated`.

## The change: no wait for an EXT_INFO that isn't coming

`Handle::best_supported_rsa_hash`, which Komando calls before signing in with any key, waits for the
server's EXT_INFO. Servers that never send one (older network gear and SSH servers) made it wait
the full second. A server sends EXT_INFO right behind its NEWKEYS or not until signing in succeeds
(RFC 8308, section 2.4), so ahead of its answer to the service request. `Msg::AwaitExtensionInfo` now
sends that request, which signing in needs anyway, and stops waiting when it is answered. The algorithm
chosen is the same. Sign-in to such a server on the same PC went from 1.00 s to 3 ms.

A server may send its banner as soon as it accepts the service, which can now be before there is a
request to send, so `WaitingAuthServiceRequest` takes a `USERAUTH_BANNER` too.

## The change: a session that ends while signing in is an error

When the connection closed before the server answered, `wait_recv_reply` said the sign-in was turned
down with no methods left, which looks like a server that doesn't say what it takes. It returns
`Error::RecvError` now, as keyboard-interactive did already.

## The change: a key held here signs at once

`authenticate_publickey` first asked the server whether the key would do, and signed only after its
answer. It now sends the signature in the first request, as RFC 4252, section 7, allows, which saves a
round trip. A refused key counts as one failed try either way. Keys of an SSH agent, which may ask the
user or need a touch, and certificates are still offered first.

## Fixes taken over from newer releases

russh 0.66 moves to an `ssh-key` that IronRDP's pins don't allow yet (see above), so these are
backported. Upstream's commits apply as they are, but for
one call in `tests/test_cert_role.rs` and two lines in the tests of `src/client/mod.rs`:

- `56299d6` (0.66.0, [GHSA-x27v-4rm5-89m6](https://github.com/Eugeny/russh/security/advisories/GHSA-x27v-4rm5-89m6),
  high): a user certificate is refused as a server's host key, and a host certificate for a
  user's sign-in. `src/session/host_cert.rs` already checked the first.
- `53a05d2` (0.66.2): a zlib stream that ends inside a packet is an error instead of a cut-off
  message.
- `a1eeffd` (0.67.0, [GHSA-2g9f-8rqf-xc75](https://github.com/Eugeny/russh/security/advisories/GHSA-2g9f-8rqf-xc75),
  low): a server that presents another host key or certificate when the keys are renewed is refused.
  Komando keeps the new `Handler::check_server_key_rekey` at its default.

Left out are fixes of code Komando doesn't use: russh's SSH server and SSH agent server, GSSAPI sign-in, and the
default answers to channels a server opens. `vendor/advisories.toml` lists every advisory with its
reason, for `tools/check-vendored-advisories.py`; its entries end with 0.65.4.

## The change: reading `known_hosts` leniently

`known_host_keys_path` skips comments, `@` markers and lines it can't parse, takes any
whitespace between fields, and reads bytes: one that isn't UTF-8, such as a comment in an old
encoding, used to end the scan before the host's own line.

`check_known_hosts_path` takes a key that matches any of the host's entries, as OpenSSH does. It
used to call the key changed as soon as one entry of the same type differed.

## The change: packets received straight into the memory they are handed on in

russh reads a packet's length and then its body from the socket. On top of a buffered reader that
was a copy of every byte, and each 256 KB of output took a new allocation. `cipher::PacketReader`
(`src/cipher/mod.rs`) reads whatever the socket has straight into a 256 KB slab, splits each packet
off it, decrypts it in place and hands it on without a copy. When a slab is full it goes back to
one whose packets have all been dropped, if there is one, and allocates only if there isn't. It
keeps up to four. `run_inner` (`src/client/mod.rs`) uses it, and goes on with the next packet in the
same turn when all of it is already here. Only the client side reads this way.

`packets_survive_any_split_and_slab_reuse` sends AES-GCM packets of random sizes in random pieces
while earlier payloads are still held. Run russh's tests with the features Komando uses (the
defaults need NASM on Windows):

```sh
cargo test --manifest-path vendor/russh/Cargo.toml --no-default-features --features ring,rsa,flate2 --lib
```

`tests::compress::compress_local_test` fails on Windows and Linux with or without this change.

## The change: a channel nobody reads doesn't hold up the others

Every message of a channel goes through a bounded queue (`Config::channel_buffer_size`), and the
client's session waited for room in it. While it waited it read nothing, so one channel whose reader
stopped held up the whole connection: a forwarded connection whose program didn't read (a paused
download through the SOCKS proxy) froze the shell. The window didn't help, as it is topped up when data
arrives, not when it is read.

What doesn't fit in the queue now goes to a `Backlog` (`src/client/backlog.rs`), which a task of its own
hands on as the reader makes room. Until it is empty (`Msg::ChannelCaughtUp`) the channel's window isn't
topped up, so it holds at most one window; only a server that ignores the window is waited for as
before. `Session::deliver` (`src/client/encrypted.rs`) does this for every channel but those with a
window of their own (the shell): that window is sized from pings, which have to wait behind the output
Komando hasn't taken.

`a_program_that_stops_reading_a_forward_does_not_hold_up_the_shell` (`tests/forwards.rs`) covers it, and
`client::backlog` has tests of its own.

## Why the receive window needs a patch

russh 0.65.1 to 0.65.4 (and its main branch as of November 2026) gives a client no say over window
adjustments: the target is always `Config::window_size`, applied to every channel, and the
`Handler::adjust_window` hook's answer is stored but never used on the client side. Without the
patch the only choice is one fixed window for shell and SFTP alike. Measured with
`throughput_ctrl_c_during_a_flood` (time from Ctrl+C to the prompt; flood speed):

| Link | Paced (patch) | Fixed 2 MiB | Fixed 8 MiB |
|---|---|---|---|
| 10 Mbit/s, 30 ms | 0.1 s; 1.2 MB/s | 1.3 s; 1.2 MB/s | 3.8 s; 1.2 MB/s |
| 100 Mbit/s, 50 ms | 0.1 s; 12.2 MB/s | 0.1 s; 12.4 MB/s | 0.4 s; 12.4 MB/s |
| 1 Gbit/s, 50 ms | 0.09 s; 110 MB/s | 0.08 s; 20 MB/s | 0.09 s; 81 MB/s |

A fixed 2 MiB also caps SFTP downloads at about 40 MB/s at 50 ms (2 MiB per round trip; 18.7
MB/s measured before the 8 MiB window, against 67 MB/s with it). A smaller fixed window shortens
the wait after Ctrl+C on slow links only in proportion (about 0.6 s at 10 Mbit/s for 1 MiB) and
costs fast distant links more.

## Updating russh

Copy the new release's crate source over this folder, apply `komando.patch` (or redo the change
by hand where it no longer applies), regenerate the patch from copies of the crate's and this
folder's `Cargo.toml` and `src` under `a/` and `b/` (`diff -ruN a/Cargo.toml b/Cargo.toml` and
`diff -ruN a/src b/src`), and run
`throughput_ctrl_c_during_a_flood` and `throughput_typing_during_sftp_transfers` (see
`docs/development.md`). If russh gains per-channel windows of its own, drop the patch.
