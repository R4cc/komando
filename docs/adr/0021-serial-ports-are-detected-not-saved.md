---
status: accepted
---

# Serial Ports are listed while they are plugged in, not saved as Hosts

A switch, router or appliance is often reached through its console port: a USB-to-serial cable
from this PC, at 9600 baud. That connection belongs to the PC and the cable, not to the device
or a Project. It is used for a while (setting up a new switch, recovering one that lost its
network) and then the cable moves on. Saving a Host for it, as MobaXterm and Tabby save a serial
session, would leave a Project full of entries that only work while one cable is plugged in.

Komando lists the **Serial Ports** it detects on this PC in a **Serial** section of the sidebar,
which shows only while a port is detected or a Saved Serial Port exists. A click opens a **Serial
Session** at once, with the settings that cable used last (9600 baud, 8 data bits, no parity,
1 stop bit and no flow control the first time). A port that isn't detected can be opened by
name from quick connect. One that is used every day can be saved to the sidebar with a name.

## Decisions

- **Detected while plugged in.** The ports are looked up every 2 seconds; `serialport` has no
  notification of a cable plugged in or out on every platform. USB adapters and real built-in
  ports are listed. Bluetooth serial ports and Linux's `/dev/ttyS*` placeholders are not, as
  most of them have no device behind them; they open by name. A Bluetooth port stays as long
  as its device is paired, in reach or not. Settings → Appearance → Show Bluetooth serial ports
  lists them too, for console adapters reached over Bluetooth. `serialport` marks Bluetooth
  ports only on Linux and macOS; on Windows they are the ones whose device in
  `HKLM\HARDWARE\DEVICEMAP\SERIALCOMM` is `\Device\BthModem*`. On macOS only the `/dev/cu.*`
  side of each port is listed, the one for calling out.
- **Settings follow the cable.** They are remembered per cable, by its USB serial number when it
  has one, else by its USB vendor and product id and the port's name, else by the port's name,
  so Windows renumbering COM3 to COM7 doesn't lose them. Adapters that report the same serial
  number (cloned chips do) are told apart by their port's name too. They are kept in `serial.toml` on this
  PC (version 1 under ADR 0019), not in `library.toml`: they describe this PC's hardware.
- **A Saved Serial Port** has a name, the port or cable it opens and its settings, and stands
  alone at the top of the Serial section; it is never part of a Project. It is shown while its
  cable is out, dimmed. A detected port a Saved Serial Port opens is listed once, as the saved
  one.
- **One Session per port.** A port can be opened by one program at a time, so a Serial Port
  has a single tab and no **+**.
- **PuTTY's settings.** Speed, data bits (5 to 8), stop bits (1, 1.5, 2), parity (None, Odd,
  Even, Mark, Space) and flow control (None, XON/XOFF, RTS/CTS, DSR/DTR), and for the
  terminal what Enter and Backspace send, a CR added to each LF received, local echo and a
  pause after each pasted line. `serialport` covers some of these; the rest are set on the
  open port by Komando on Windows (all of them) and Linux (Mark and Space). Where the system
  can't do one (1.5 stop bits and DSR/DTR on Linux and macOS, Mark and Space on macOS) it is
  shown, switched off, with the reason.
- **Send break** and the speed are in the Serial Session's right-click menu, on its row and
  its tab, and a speed picked there applies at once, also while connected. The title bar shows
  the speed and framing ("9600 8N1"), which opens the port's settings.
- **Unplugged** ends the Session, keeping its output. When the same cable comes back while
  the tab is open, it reconnects by itself.

## Considered

- **A Serial Session Type on a Host**, as a tab beside Terminal and Files (ADR 0020). It ties a
  port on this PC to a saved machine. It may fit a console server later, which serves many
  devices' consoles over the network.
- **Saved serial profiles only**, as in MobaXterm and Tabby: a setup step before every new
  cable, and entries left behind.
- **A dialog on every connect**, as in SecureCRT's Quick Connect. It is still there for a port
  that isn't detected, and for changing settings, but a plugged-in cable needs one click.

## Consequences

- `serialport` is built without `libudev`: on Linux it reads the ports and their USB details
  from `/sys/class/tty`, so Komando doesn't link to `libudev`.
- On Linux the user must be in the group that owns the port (`dialout` on Debian and Ubuntu,
  `uucp` on Arch); opening it says so when it is refused.
- Serial Sessions aren't restored at start (`tabs.toml`): the cable may be gone.
- A serial line has no window size, so full-screen programs on the device don't learn the
  terminal's size from Komando.
