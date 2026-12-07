---
status: accepted
---

# A Remote Desktop's quality is picked from the link

A Remote Desktop's picture quality (High, Medium, Low; the toolbar's **Quality**) traded detail
for speed only when the user changed it, and new desktops started at High. Over a slow or far
link that meant a sluggish desktop until someone thought of the setting, and back on the LAN a
desktop left at Low stayed coarse for no reason.

The choice gains **Auto**, now what new remote desktops start with. When an Auto desktop
connects, Komando picks High, Medium or Low from how long the connection took to open:

- **Measured where it costs nothing.** The TCP handshake for a desktop reached directly (after
  the name lookup, which says nothing about the link), or opening the tunnel through the Host's
  SSH connection for one reached through it. Both are about a round trip to the desktop on the
  very path its picture will take, before anything of the remote desktop protocol is sent.
- **Under 30 ms: High.** A LAN, or a link that feels like one; the same line SSH compression
  (ADR 0026) and Predictive Echo (ADR 0024) draw.
- **30 ms to 150 ms: Medium.** Across a country or a continent, through a VPN.
- **150 ms or more: Low.** Across an ocean, over satellite or a congested mobile link.

What each level means is as before: for RDP, which visual effects the server leaves out
(`performance_flags`); for VNC, how many colors it sends (`pixel_format`). The toolbar button
stays "Quality: Auto", so the toolbar doesn't shift when the connection comes up; its tooltip and
menu show the pick ("Medium for this connection"), and the debug log says how long the link took. Choosing High,
Medium or Low still fixes the quality for that desktop.

## Scoped down

- **No throughput measurement.** Nothing of the desktop's traffic flows before the protocol has
  to be told the quality: RDP's performance flags go in the client info, and VNC's pixel format
  in the handshake. Measuring would mean sending test data first, which costs on exactly the
  links it is meant to help. A near but narrow link (a slow DSL line next door) is not caught;
  choosing Medium or Low covers it.
- **VNC doesn't change its colors mid-session.** RFB allows a new pixel format at any time, but
  vnc-rs (0.6) sends one only in its handshake and decodes with that one throughout. Doing it
  would mean patching vnc-rs; reconnecting with another quality is what the menu already does.
- **RDP decides at connect only**, as the protocol does: performance flags can't change in a
  session. Its own auto-detection (`ConnectionType::Autodetect`) still tunes what the server
  sends within them.
- H.264 (the graphics pipeline) is out of scope: Komando ships no codec for it.

## One measurement

The round trip is one sample, taken as the connection opens. A spike then can pick a level
lower than the link deserves for that connection; it costs some detail, never a failure, and the
next connection measures again. Averaging several samples would need several connections, or
traffic that isn't there yet.

## Saved desktops keep their quality

Until now a desktop saved without viewer options was at High, the default, and nothing about it
said so in `library.toml`. The defaults stay as they were, so those desktops keep High; only
desktops added from now on (in the Host form, or imported) start at Auto, written out as
`quality = "auto"`. A desktop whose quality was chosen keeps it.

## Consequences

- `library.toml` goes to version 4 (ADR 0019): an older Komando can't read `quality = "auto"`
  and so must not save over a file that has it.
- New remote desktops write their viewer options to `library.toml` from the start, since Auto
  is not the default of a desktop saved without them.
