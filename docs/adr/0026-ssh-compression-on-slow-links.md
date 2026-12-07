---
status: accepted
---

# SSH traffic is compressed on slow links

russh can compress an SSH connection with zlib, but its default list of methods puts `none`
first, and the server takes the first method of the client's list it knows: Komando never
compressed. On a link far away or slow (a VPN across continents, a mobile connection, a satellite
uplink), output, listings and transfers of text then cost several times the bytes they need to.

A setting in Settings → General, **Compress SSH traffic**, chooses **Off**, **Auto** (the
default) or **On**. It applies to every hop's connection: a terminal's, a Files Session's and
each Jump Host's on the way.

- **On** offers `zlib@openssh.com`, then `zlib`, then `none`: the server compresses wherever it can.
- **Off** offers `none` first (then the two zlib methods, for the rare server that insists).
- **Auto** decides per hop, from how long the hop took to answer before its key exchange: the TCP
  handshake for a hop reached directly, or opening the tunnel through the Jump Host before it.
  Both take about a round trip to the hop. 30 ms or more compresses, as On; less doesn't, as Off.

## Why 30 ms, and why not always

- **On a LAN, zlib is the bottleneck.** OpenSSH compresses at zlib's default level, some tens of
  MB/s on one core. Komando parses hundreds of MB/s of output (`tests/throughput.rs`), and a LAN
  carries it; compressing there would cap `cat` of a large log at a fraction of that, and costs
  CPU on both ends for nothing.
- **Far away, the round trip is the bottleneck.** Output and transfers are bounded by what is on
  its way per round trip (SSH's window, the shell's paced window, SFTP's flow control), and text
  compresses to a third or less, so the same bytes in flight carry several times the output.
  30 ms is where Predictive Echo also starts to show itself (ADR 0024): the link no longer feels
  local.
- **Measured before the key exchange.** Compression is negotiated in the key exchange, the first
  thing the connection does, so the decision can only use what is known by then. The handshake
  (or the tunnel's opening) is a real round trip on that very path; the latency pings that come
  later would be too late. The client settings are therefore built per hop once its socket or
  tunnel is up.
- **`zlib@openssh.com` first.** It starts compressing only after signing in, so nothing an
  unauthenticated server sends reaches the decompressor. Plain `zlib` is offered after it for
  servers that don't have the delayed variant.

## Considered

- **A setting per Host.** Auto picks the right thing per hop, including a near Host behind a far
  Jump Host. A Host-level override can come later if a case needs it.
- **Deciding from throughput too.** A slow but near link (a 1 Mbit/s DSL line next door) would
  benefit and isn't caught by the round trip. Measuring throughput needs traffic, which isn't
  there before the key exchange; On covers it.
- **Re-negotiating compression later**, with a re-key once the latency pings know the link.
  russh doesn't offer a re-key with other algorithms, and it would add a pause mid-session.

## Consequences

- `settings.toml` gains `ssh_compression` (`off`, `auto`, `on`). A new optional field: its
  version stays as it is (ADR 0019).
- Hosts 30 ms or more away now get compressed connections by default. The connection log in the
  debug log says which method was offered first for each hop.
