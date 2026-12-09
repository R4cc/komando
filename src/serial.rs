//! Serial Ports (ADR 0021): the ports on this PC, the settings each cable was last used with,
//! and the Saved Serial Ports, kept in `serial.toml`.

use std::io;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::model::{DataVersion, Unreadable, load_toml, new_id, save_toml};

/// The speeds offered in menus; any other can be typed in.
pub const SPEEDS: [u32; 8] = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200];

/// How long Send break holds the line, within the 250 to 500 ms devices expect.
pub const BREAK: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
    Mark,
    Space,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StopBits {
    #[default]
    #[serde(rename = "1")]
    One,
    #[serde(rename = "1.5")]
    OneAndHalf,
    #[serde(rename = "2")]
    Two,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowControl {
    #[default]
    None,
    XonXoff,
    RtsCts,
    DsrDtr,
}

/// What Enter sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Enter {
    #[default]
    Cr,
    CrLf,
}

/// What Backspace sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backspace {
    /// DEL (^?), as PuTTY sends by default.
    #[default]
    Delete,
    /// ^H.
    CtrlH,
}

impl Parity {
    pub const ALL: [Parity; 5] = [Parity::None, Parity::Odd, Parity::Even, Parity::Mark, Parity::Space];

    pub fn label(self) -> &'static str {
        match self {
            Parity::None => "None",
            Parity::Odd => "Odd",
            Parity::Even => "Even",
            Parity::Mark => "Mark",
            Parity::Space => "Space",
        }
    }

    fn letter(self) -> char {
        self.label().chars().next().unwrap_or('N')
    }

    /// Why this system can't use it, if it can't.
    pub fn unsupported(self) -> Option<&'static str> {
        match self {
            Parity::Mark | Parity::Space if cfg!(target_os = "macos") => Some("macOS has no mark or space parity."),
            _ => None,
        }
    }
}

impl StopBits {
    pub const ALL: [StopBits; 3] = [StopBits::One, StopBits::OneAndHalf, StopBits::Two];

    pub fn label(self) -> &'static str {
        match self {
            StopBits::One => "1",
            StopBits::OneAndHalf => "1.5",
            StopBits::Two => "2",
        }
    }

    pub fn unsupported(self) -> Option<&'static str> {
        match self {
            StopBits::OneAndHalf if !cfg!(windows) => Some("Only Windows can send 1.5 stop bits."),
            _ => None,
        }
    }
}

impl FlowControl {
    pub const ALL: [FlowControl; 4] = [FlowControl::None, FlowControl::XonXoff, FlowControl::RtsCts, FlowControl::DsrDtr];

    pub fn label(self) -> &'static str {
        match self {
            FlowControl::None => "None",
            FlowControl::XonXoff => "XON/XOFF",
            FlowControl::RtsCts => "RTS/CTS",
            FlowControl::DsrDtr => "DSR/DTR",
        }
    }

    pub fn unsupported(self) -> Option<&'static str> {
        match self {
            FlowControl::DsrDtr if !cfg!(windows) => Some("Only Windows has DSR/DTR flow control."),
            _ => None,
        }
    }
}

impl Enter {
    pub const ALL: [Enter; 2] = [Enter::Cr, Enter::CrLf];

    pub fn label(self) -> &'static str {
        match self {
            Enter::Cr => "CR",
            Enter::CrLf => "CR LF",
        }
    }
}

impl Backspace {
    pub const ALL: [Backspace; 2] = [Backspace::Delete, Backspace::CtrlH];

    pub fn label(self) -> &'static str {
        match self {
            Backspace::Delete => "DEL (^?)",
            Backspace::CtrlH => "^H",
        }
    }
}

/// How a Serial Port is opened and how its terminal talks to it, as in PuTTY's Serial panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialConfig {
    pub speed: u32,
    pub data_bits: u8,
    pub stop_bits: StopBits,
    pub parity: Parity,
    pub flow: FlowControl,
    pub enter: Enter,
    pub backspace: Backspace,
    /// Add a CR to each LF received, for devices that end lines with LF only.
    pub implicit_cr: bool,
    /// Show what is typed, for devices that don't echo it.
    pub local_echo: bool,
    /// A pause after each line of a paste, for consoles that drop characters at low speeds.
    pub paste_delay_ms: u32,
}

impl Default for SerialConfig {
    /// What most switch and router consoles expect: 9600 baud, 8N1, no flow control.
    fn default() -> Self {
        Self {
            speed: 9600,
            data_bits: 8,
            stop_bits: StopBits::One,
            parity: Parity::None,
            flow: FlowControl::None,
            enter: Enter::Cr,
            backspace: Backspace::Delete,
            implicit_cr: false,
            local_echo: false,
            paste_delay_ms: 0,
        }
    }
}

impl SerialConfig {
    /// "9600 8N1", with the flow control when there is one: "115200 8N1 · RTS/CTS".
    pub fn summary(&self) -> String {
        let line = format!("{} {}{}{}", self.speed, self.data_bits, self.parity.letter(), self.stop_bits.label());
        match self.flow {
            FlowControl::None => line,
            flow => format!("{line} · {}", flow.label()),
        }
    }

    /// What a key press sends to the device: Enter and Backspace as set.
    pub fn translate_input(&self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        for &byte in bytes {
            match byte {
                b'\r' if self.enter == Enter::CrLf => out.extend_from_slice(b"\r\n"),
                0x7f if self.backspace == Backspace::CtrlH => out.push(0x08),
                byte => out.push(byte),
            }
        }
        out
    }

    /// What arrived, as the terminal should show it: a CR added to each LF if asked.
    pub fn translate_output<'a>(&self, bytes: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
        if !self.implicit_cr || !bytes.contains(&b'\n') {
            return bytes.into();
        }
        let mut out = Vec::new();
        Self::expand_implicit_cr(bytes, &mut out);
        out.into()
    }

    /// Like [`Self::translate_output`], reusing `scratch` across reads so high-speed consoles
    /// with `implicit_cr` enabled do not allocate per read.
    pub fn translate_output_into<'a>(&self, bytes: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
        if !self.implicit_cr || !bytes.contains(&b'\n') {
            return bytes;
        }
        scratch.clear();
        Self::expand_implicit_cr(bytes, scratch);
        scratch
    }

    fn expand_implicit_cr(bytes: &[u8], out: &mut Vec<u8>) {
        out.reserve(bytes.len() + 8);
        let mut rest = bytes;
        while let Some(pos) = rest.iter().position(|&b| b == b'\n') {
            out.extend_from_slice(&rest[..pos]);
            out.extend_from_slice(b"\r\n");
            rest = &rest[pos + 1..];
        }
        out.extend_from_slice(rest);
    }

    /// What local echo shows for typed bytes: a new line for Enter, erasing for Backspace.
    pub fn echo(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            match byte {
                b'\r' => out.extend_from_slice(b"\r\n"),
                b'\n' => {}
                0x7f | 0x08 => out.extend_from_slice(b"\x08 \x08"),
                byte => out.push(byte),
            }
        }
        out
    }
}

/// A Serial Port saved to the sidebar with a name (a Saved Serial Port).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedPort {
    pub id: String,
    pub name: String,
    /// The port it opens when its cable isn't recognized: "COM3", "/dev/ttyUSB0".
    pub port: String,
    /// The cable it opens wherever it is plugged in (see [`DetectedPort::cable`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cable: Option<String>,
    #[serde(default)]
    pub config: SerialConfig,
}

/// The settings a cable was last used with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CableSettings {
    pub cable: String,
    #[serde(default)]
    pub config: SerialConfig,
}

/// `serial.toml`: the Saved Serial Ports and the settings remembered for each cable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SerialFile {
    #[serde(default, rename = "port", skip_serializing_if = "Vec::is_empty")]
    pub saved: Vec<SavedPort>,
    #[serde(default, rename = "cable", skip_serializing_if = "Vec::is_empty")]
    pub cables: Vec<CableSettings>,
}

impl SerialFile {
    pub const FILE: &'static str = "serial.toml";
    /// The newest layout of the file this version reads and writes (see [`DataVersion`]).
    pub const VERSION: DataVersion = 1;

    pub fn load(dir: &Path) -> (Self, Option<Unreadable>) {
        let (file, unreadable) = load_toml(dir, Self::FILE, Self::VERSION, "your serial ports", "serial port settings");
        (file.unwrap_or_default(), unreadable)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        save_toml(dir, Self::FILE, Self::VERSION, self)
    }

    /// The settings `cable` was last used with, or the defaults.
    pub fn settings_for(&self, cable: &str) -> SerialConfig {
        self.cables.iter().find(|c| c.cable == cable).map(|c| c.config).unwrap_or_default()
    }

    /// Remember `config` for `cable`. The defaults aren't kept: they need no entry.
    pub fn remember(&mut self, cable: &str, config: SerialConfig) {
        self.cables.retain(|c| c.cable != cable);
        if config != SerialConfig::default() {
            self.cables.push(CableSettings { cable: cable.to_string(), config });
        }
    }

    pub fn saved(&self, id: &str) -> Option<&SavedPort> {
        self.saved.iter().find(|s| s.id == id)
    }

    /// The Saved Serial Port that opens this port, by its cable or else its name.
    pub fn saved_for(&self, port: &DetectedPort) -> Option<&SavedPort> {
        self.saved
            .iter()
            .find(|s| s.cable.as_deref() == Some(port.cable.as_str()))
            .or_else(|| self.saved.iter().find(|s| s.cable.is_none() && same_port(&s.port, &port.name)))
    }

    /// Save a port to the sidebar. Returns its id.
    pub fn add_saved(&mut self, name: &str, port: &str, cable: Option<String>, config: SerialConfig) -> String {
        let id = new_id();
        self.saved.push(SavedPort { id: id.clone(), name: name.trim().to_string(), port: port.to_string(), cable, config });
        id
    }

    pub fn remove_saved(&mut self, id: &str) {
        self.saved.retain(|s| s.id != id);
    }
}

/// Whether two port names are the same port: Windows' names don't care about case.
pub fn same_port(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// A Serial Port found on this PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedPort {
    /// What it is opened as: "COM3", "/dev/ttyUSB0", "/dev/cu.usbserial-A10K".
    pub name: String,
    /// The adapter's product name, when it says one: "FT232R USB UART".
    pub product: Option<String>,
    /// What its settings are remembered by: the USB serial number when the cable has one,
    /// else its USB vendor and product id with the port's name, else the port's name.
    pub cable: String,
}

/// The cable key of a port that wasn't detected, opened by name.
pub fn cable_of_name(name: &str) -> String {
    format!("port:{}", if cfg!(windows) { name.to_ascii_uppercase() } else { name.to_string() })
}

/// A port's name as the sidebar shows it: "COM3", "ttyUSB0", "cu.usbserial-A10K".
pub fn short_name(name: &str) -> &str {
    name.strip_prefix("/dev/").unwrap_or(name)
}

/// The Serial Ports on this PC now, in name order (COM3 before COM10). Linux's `/dev/ttyS*`
/// placeholders are left out, and Bluetooth ports unless `bluetooth`; on macOS only the `cu.`
/// side is listed.
pub fn detect(bluetooth: bool) -> Vec<DetectedPort> {
    // Without libudev, serialport reads `/sys/class/tty` and panics when it isn't there.
    #[cfg(target_os = "linux")]
    if !Path::new("/sys/class/tty").is_dir() {
        return vec![];
    }
    let Ok(ports) = serialport::available_ports() else { return vec![] };
    // `serialport` reports Bluetooth ports only on Linux and macOS; on Windows they are told
    // apart by the device behind them.
    let windows_bluetooth = if cfg!(windows) && !bluetooth { windows_bluetooth_ports() } else { Vec::new() };
    let mut found: Vec<DetectedPort> = ports
        .into_iter()
        .filter_map(|info| {
            let name = info.port_name;
            if cfg!(target_os = "macos") && !name.starts_with("/dev/cu.") {
                return None;
            }
            if windows_bluetooth.iter().any(|port| same_port(port, &name)) {
                return None;
            }
            match info.port_type {
                serialport::SerialPortType::BluetoothPort if !bluetooth => None,
                serialport::SerialPortType::UsbPort(usb) => {
                    let cable = match usb.serial_number.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(serial) => format!("usb:{:04x}:{:04x}:{serial}", usb.vid, usb.pid),
                        None => format!("usb:{:04x}:{:04x}@{}", usb.vid, usb.pid, cable_of_name(&name)),
                    };
                    let product = usb.product.as_deref().map(|p| product_name(p, &name)).filter(|p| !p.is_empty());
                    Some(DetectedPort { product, cable, name })
                }
                serialport::SerialPortType::Unknown if name.starts_with("/dev/ttyS") => None,
                _ => Some(DetectedPort { cable: cable_of_name(&name), product: None, name }),
            }
        })
        .collect();
    found.sort_by_key(|port| natural_key(&port.name));
    found.dedup_by(|a, b| a.name == b.name);
    distinguish_cables(&mut found);
    found
}

/// The COM ports of Windows' own Bluetooth stack. Each paired device that offers a serial
/// port gets one or two ("Standard Serial over Bluetooth link"), listed until it is unpaired
/// whether or not it is in reach; opening one connects to the device, or waits for it.
#[cfg(windows)]
fn windows_bluetooth_ports() -> Vec<String> {
    use windows::Win32::System::Registry::*;
    use windows::core::{PWSTR, w};
    let mut key = HKEY::default();
    let mut ports = Vec::new();
    // What each port's driver registered, as "\Device\BthModem0" = "COM7".
    unsafe {
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("HARDWARE\\DEVICEMAP\\SERIALCOMM"), None, KEY_READ, &mut key).is_err() {
            return ports;
        }
        for index in 0..1024 {
            let mut device = [0u16; 256];
            let mut device_len = device.len() as u32;
            let mut port = [0u16; 64];
            let mut port_bytes = std::mem::size_of_val(&port) as u32;
            let mut kind = 0u32;
            let result = RegEnumValueW(
                key,
                index,
                Some(PWSTR(device.as_mut_ptr())),
                &mut device_len,
                None,
                Some(&mut kind),
                Some(port.as_mut_ptr().cast()),
                Some(&mut port_bytes),
            );
            if result == windows::Win32::Foundation::ERROR_NO_MORE_ITEMS {
                break;
            }
            if result.is_err() || REG_VALUE_TYPE(kind) != REG_SZ {
                continue;
            }
            let device = String::from_utf16_lossy(&device[..device_len as usize]);
            let port = &port[..(port_bytes as usize / 2).min(port.len())];
            let end = port.iter().position(|&c| c == 0).unwrap_or(port.len());
            if is_bluetooth_device(&device) {
                ports.push(String::from_utf16_lossy(&port[..end]).trim().to_string());
            }
        }
        let _ = RegCloseKey(key);
    }
    ports
}

#[cfg(not(windows))]
fn windows_bluetooth_ports() -> Vec<String> {
    Vec::new()
}

/// A device in Windows' list of serial ports that belongs to its Bluetooth stack.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn is_bluetooth_device(device: &str) -> bool {
    device.to_ascii_lowercase().starts_with("\\device\\bthmodem")
}

/// Adapters that claim the same USB serial number (cloned chips do) are told apart by their
/// port's name, as those without one are.
fn distinguish_cables(ports: &mut [DetectedPort]) {
    let keys: Vec<String> = ports.iter().map(|p| p.cable.clone()).collect();
    for port in ports.iter_mut() {
        if keys.iter().filter(|k| **k == port.cable).count() > 1 {
            port.cable = format!("{}@{}", port.cable, cable_of_name(&port.name));
        }
    }
}

/// A product name without the port Windows puts in it: "USB Serial Port (COM3)" is "USB Serial
/// Port".
fn product_name(product: &str, port: &str) -> String {
    let product = product.trim();
    let suffix = format!("({})", short_name(port));
    product.strip_suffix(suffix.as_str()).unwrap_or(product).trim().to_string()
}

/// Sorts names with their numbers as numbers: COM3 before COM10.
fn natural_key(name: &str) -> (String, u64) {
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (stem, number) = name.split_at(name.len() - digits);
    (stem.to_string(), number.parse().unwrap_or(0))
}

/// The open port: Windows' COM port or a Unix TTY, both of which the system's own settings
/// can reach beyond what `serialport` sets.
#[cfg(windows)]
pub type Port = serialport::COMPort;
#[cfg(not(windows))]
pub type Port = serialport::TTYPort;

/// Open `name` with `config`. A port just closed by the same Session (a reconnect) may still be
/// held for a moment, so one in use is tried again for a second.
pub fn open(name: &str, config: &SerialConfig) -> Result<Port, String> {
    let mut tries = 0;
    loop {
        let result = serialport::new(name, config.speed).timeout(Duration::from_millis(100)).open_native();
        match result {
            Ok(mut port) => {
                configure(&mut port, config).map_err(|err| format!("Couldn't set up {}: {err}", short_name(name)))?;
                return Ok(port);
            }
            Err(err) => {
                let message = open_error(name, &err);
                if tries < 5 && is_busy(&err) {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                return Err(message);
            }
        }
    }
}

fn is_busy(err: &serialport::Error) -> bool {
    let text = err.description.to_lowercase();
    (cfg!(windows) && matches!(err.kind, serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied)))
        || text.contains("busy")
        || text.contains("in use")
        || text.contains("access is denied")
}

/// Why `name` couldn't be opened, for the user.
fn open_error(name: &str, err: &serialport::Error) -> String {
    let short = short_name(name);
    if is_busy(err) {
        return format!("{short} is in use by another program. Close it there, then try again.");
    }
    match err.kind {
        serialport::ErrorKind::NoDevice | serialport::ErrorKind::Io(io::ErrorKind::NotFound) => {
            format!("{short} isn't there. Is the cable plugged in?")
        }
        serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied) => permission_error(name),
        _ => format!("Couldn't open {short}: {}", err.description),
    }
}

/// On Linux a port belongs to a group (`dialout` on Debian and Ubuntu, `uucp` on Arch): say
/// which, and how to join it.
fn permission_error(name: &str) -> String {
    let short = short_name(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let group = std::fs::metadata(name).ok().and_then(|meta| group_name(meta.gid()));
        if let Some(group) = group {
            return format!(
                "You aren't allowed to open {short}: it belongs to the {group} group. Add yourself with `sudo usermod -aG {group} $USER`, then sign out and in again."
            );
        }
    }
    format!("You aren't allowed to open {short}.")
}

#[cfg(unix)]
fn group_name(gid: u32) -> Option<String> {
    let groups = std::fs::read_to_string("/etc/group").ok()?;
    groups.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let id: u32 = fields.nth(1)?.parse().ok()?;
        (id == gid).then(|| name.to_string())
    })
}

/// Set the port up as `config` says: what `serialport` covers first, then what only the
/// system's own settings can (Mark and Space parity, 1.5 stop bits, DSR/DTR flow control).
pub fn configure(port: &mut Port, config: &SerialConfig) -> serialport::Result<()> {
    use serialport::SerialPort as _;
    port.set_baud_rate(config.speed)?;
    port.set_data_bits(match config.data_bits {
        5 => serialport::DataBits::Five,
        6 => serialport::DataBits::Six,
        7 => serialport::DataBits::Seven,
        _ => serialport::DataBits::Eight,
    })?;
    port.set_parity(match config.parity {
        Parity::Odd => serialport::Parity::Odd,
        Parity::Even => serialport::Parity::Even,
        _ => serialport::Parity::None,
    })?;
    port.set_stop_bits(match config.stop_bits {
        StopBits::Two => serialport::StopBits::Two,
        _ => serialport::StopBits::One,
    })?;
    port.set_flow_control(match config.flow {
        FlowControl::XonXoff => serialport::FlowControl::Software,
        FlowControl::RtsCts => serialport::FlowControl::Hardware,
        _ => serialport::FlowControl::None,
    })?;
    system::configure(port, config)
}

#[cfg(windows)]
mod system {
    use std::os::windows::io::AsRawHandle as _;

    use windows::Win32::Devices::Communication::{DCB, GetCommState, MARKPARITY, ONE5STOPBITS, SPACEPARITY, SetCommState};
    use windows::Win32::Foundation::HANDLE;

    use super::{FlowControl, Parity, Port, SerialConfig, StopBits};

    // The DCB's flags, by bit (see DCB in the Windows documentation).
    const PARITY_CHECK: u32 = 1 << 1;
    const OUT_DSR_FLOW: u32 = 1 << 3;
    const DTR_CONTROL: u32 = 0b11 << 4;
    const DTR_HANDSHAKE: u32 = 0b10 << 4;
    const DSR_SENSITIVITY: u32 = 1 << 6;

    /// What `serialport` can't set: Mark and Space parity, 1.5 stop bits, DSR/DTR flow control.
    /// Run after it on every change, as it leaves DSR/DTR flow control as it was: switched to
    /// another, the port drops it here.
    pub fn configure(port: &mut Port, config: &SerialConfig) -> serialport::Result<()> {
        let handle = HANDLE(port.as_raw_handle());
        let mut dcb = DCB { DCBlength: size_of::<DCB>() as u32, ..Default::default() };
        let failed = |err: windows::core::Error| serialport::Error::new(serialport::ErrorKind::Unknown, err.message());
        unsafe { GetCommState(handle, &mut dcb) }.map_err(failed)?;
        match config.parity {
            Parity::Mark => {
                dcb.Parity = MARKPARITY;
                dcb._bitfield |= PARITY_CHECK;
            }
            Parity::Space => {
                dcb.Parity = SPACEPARITY;
                dcb._bitfield |= PARITY_CHECK;
            }
            _ => {}
        }
        if config.stop_bits == StopBits::OneAndHalf {
            dcb.StopBits = ONE5STOPBITS;
        }
        if config.flow == FlowControl::DsrDtr {
            dcb._bitfield = (dcb._bitfield & !DTR_CONTROL) | DTR_HANDSHAKE | OUT_DSR_FLOW | DSR_SENSITIVITY;
        } else if dcb._bitfield & DTR_CONTROL == DTR_HANDSHAKE {
            // Back to what `serialport` opens a port with: DTR off, DSR ignored.
            dcb._bitfield &= !(DTR_CONTROL | OUT_DSR_FLOW | DSR_SENSITIVITY);
        }
        unsafe { SetCommState(handle, &dcb) }.map_err(failed)
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::os::fd::AsRawFd as _;

    use super::{Parity, Port, SerialConfig};

    /// What `serialport` can't set: Mark and Space parity, through CMSPAR. Run after it on
    /// every change, as it leaves CMSPAR as it was: switched to another parity, it is cleared.
    pub fn configure(port: &mut Port, config: &SerialConfig) -> serialport::Result<()> {
        let fd = port.as_raw_fd();
        let failed = || serialport::Error::from(std::io::Error::last_os_error());
        // SAFETY: `termios` is plain data, and `fd` is the open port's for this call.
        unsafe {
            let mut termios: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut termios) != 0 {
                return Err(failed());
            }
            match config.parity {
                Parity::Mark => termios.c_cflag |= libc::PARENB | libc::CMSPAR | libc::PARODD,
                Parity::Space => {
                    termios.c_cflag |= libc::PARENB | libc::CMSPAR;
                    termios.c_cflag &= !libc::PARODD;
                }
                _ if termios.c_cflag & libc::CMSPAR == 0 => return Ok(()),
                _ => termios.c_cflag &= !libc::CMSPAR,
            }
            if libc::tcsetattr(fd, libc::TCSANOW, &termios) != 0 {
                return Err(failed());
            }
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    use super::{Port, SerialConfig};

    /// macOS has nothing beyond what `serialport` sets: the dialog shows those as unavailable.
    pub fn configure(_: &mut Port, _: &SerialConfig) -> serialport::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_like_putty() {
        assert_eq!(SerialConfig::default().summary(), "9600 8N1");
        let config = SerialConfig { speed: 115200, data_bits: 7, parity: Parity::Even, stop_bits: StopBits::Two, flow: FlowControl::RtsCts, ..Default::default() };
        assert_eq!(config.summary(), "115200 7E2 · RTS/CTS");
    }

    #[test]
    fn enter_and_backspace_send_what_is_set() {
        let config = SerialConfig { enter: Enter::CrLf, backspace: Backspace::CtrlH, ..Default::default() };
        assert_eq!(config.translate_input(b"ls\r\x7f"), b"ls\r\n\x08");
        assert_eq!(SerialConfig::default().translate_input(b"ls\r\x7f"), b"ls\r\x7f");
    }

    #[test]
    fn adds_a_cr_to_each_lf_only_when_asked() {
        let config = SerialConfig { implicit_cr: true, ..Default::default() };
        assert_eq!(&*config.translate_output(b"a\nb"), b"a\r\nb");
        assert_eq!(&*SerialConfig::default().translate_output(b"a\nb"), b"a\nb");
        let mut scratch = Vec::new();
        assert_eq!(config.translate_output_into(b"no newline", &mut scratch), b"no newline");
        assert_eq!(scratch.capacity(), 0, "no allocation when there is no LF");
        assert_eq!(config.translate_output_into(b"\na\nb\n", &mut scratch), b"\r\na\r\nb\r\n");
        let cap = scratch.capacity();
        assert_eq!(config.translate_output_into(b"x\ny", &mut scratch), b"x\r\ny");
        assert_eq!(scratch.capacity(), cap, "reuses scratch without reallocating");
    }

    #[test]
    fn echo_moves_to_a_new_line_and_erases() {
        assert_eq!(SerialConfig::echo(b"ab\x7f\r"), b"ab\x08 \x08\r\n");
    }

    #[test]
    fn sorts_numbers_as_numbers_and_drops_the_windows_port_suffix() {
        let mut names = ["COM10", "COM3", "COM1"];
        names.sort_by_key(|n| natural_key(n));
        assert_eq!(names, ["COM1", "COM3", "COM10"]);
        assert_eq!(product_name("USB Serial Port (COM3)", "COM3"), "USB Serial Port");
        assert_eq!(product_name("FT232R USB UART", "/dev/ttyUSB0"), "FT232R USB UART");
    }

    #[test]
    fn tells_windows_bluetooth_ports_by_their_device() {
        assert!(is_bluetooth_device(r"\Device\BthModem0"));
        assert!(is_bluetooth_device(r"\Device\BTHMODEM12"));
        assert!(!is_bluetooth_device(r"\Device\VCP0"));
        assert!(!is_bluetooth_device(r"\Device\Serial0"));
        assert!(!is_bluetooth_device(r"\Device\USBSER000"));
    }

    #[test]
    fn cables_claiming_one_serial_number_are_told_apart_by_port() {
        let port = |name: &str, cable: &str| DetectedPort { name: name.into(), product: None, cable: cable.into() };
        let mut ports = vec![port("COM3", "usb:0403:6001:A50285BI"), port("COM4", "usb:0403:6001:A50285BI"), port("COM5", "usb:0403:6001:B1")];
        distinguish_cables(&mut ports);
        assert_ne!(ports[0].cable, ports[1].cable);
        assert_eq!(ports[2].cable, "usb:0403:6001:B1");
    }

    #[test]
    fn remembers_settings_per_cable_and_finds_saved_ports() {
        let mut file = SerialFile::default();
        let fast = SerialConfig { speed: 115200, ..Default::default() };
        file.remember("usb:0403:6001:A1", fast);
        assert_eq!(file.settings_for("usb:0403:6001:A1"), fast);
        assert_eq!(file.settings_for("usb:0403:6001:B2"), SerialConfig::default());
        // Back to the defaults: nothing left to remember.
        file.remember("usb:0403:6001:A1", SerialConfig::default());
        assert!(file.cables.is_empty());

        let by_cable = file.add_saved("Core switch", "COM3", Some("usb:0403:6001:A1".into()), fast);
        let by_name = file.add_saved("Lab", "COM4", None, SerialConfig::default());
        let port = |name: &str, cable: &str| DetectedPort { name: name.into(), product: None, cable: cable.into() };
        // The cable moved to COM7: still the saved one.
        assert_eq!(file.saved_for(&port("COM7", "usb:0403:6001:A1")).map(|s| s.id.as_str()), Some(by_cable.as_str()));
        assert_eq!(file.saved_for(&port("COM4", "port:COM4")).map(|s| s.id.as_str()), Some(by_name.as_str()));
        assert!(file.saved_for(&port("COM5", "port:COM5")).is_none());
    }

    /// A pseudo-terminal stands in for a cable: it takes the same settings a serial line
    /// does, so opening, setting it up and talking through it can be tried without one.
    #[cfg(target_os = "linux")]
    #[test]
    fn opens_sets_up_and_talks_through_a_port() {
        use std::io::{Read as _, Write as _};
        use std::os::fd::FromRawFd as _;
        let (mut device, mut line) = (0, 0);
        // SAFETY: openpty writes two descriptors it opened; the names and sizes may be null.
        let opened = unsafe { libc::openpty(&mut device, &mut line, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
        assert_eq!(opened, 0);
        // SAFETY: `line` is open; ttyname returns a string owned by libc, copied at once.
        let name = unsafe { std::ffi::CStr::from_ptr(libc::ttyname(line)) }.to_string_lossy().into_owned();
        // SAFETY: both descriptors were just opened and are owned by these files alone.
        let (mut device, _line) = unsafe { (std::fs::File::from_raw_fd(device), std::fs::File::from_raw_fd(line)) };

        let mut port = open(&name, &SerialConfig::default()).unwrap();
        let config = SerialConfig { speed: 115200, data_bits: 7, parity: Parity::Mark, stop_bits: StopBits::Two, ..Default::default() };
        configure(&mut port, &config).unwrap();
        use serialport::SerialPort as _;
        // Linux keeps a pseudo-terminal at 8 data bits without parity, whatever it is set to.
        assert_eq!(port.baud_rate().unwrap(), 115200);
        assert_eq!(port.stop_bits().unwrap(), serialport::StopBits::Two);

        port.write_all(b"show version\r").unwrap();
        let mut got = vec![0; 64];
        let n = device.read(&mut got).unwrap();
        assert_eq!(&got[..n], b"show version\r");
        device.write_all(b"Switch#").unwrap();
        let mut got = vec![0; 64];
        let n = port.read(&mut got).unwrap();
        assert_eq!(&got[..n], b"Switch#");
    }

    #[test]
    fn roundtrips_through_toml() {
        let dir = std::env::temp_dir().join(format!("komando-serial-{}", new_id()));
        let mut file = SerialFile::default();
        file.add_saved("Core switch", "/dev/ttyUSB0", Some("usb:0403:6001:A1".into()), SerialConfig {
            parity: Parity::Mark,
            stop_bits: StopBits::OneAndHalf,
            flow: FlowControl::DsrDtr,
            ..Default::default()
        });
        file.remember("port:/dev/ttyACM0", SerialConfig { speed: 115200, ..Default::default() });
        file.save(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join(SerialFile::FILE)).unwrap();
        assert!(text.starts_with("version = 1\n"), "{text}");
        assert_eq!(SerialFile::load(&dir), (file, None));
        std::fs::remove_dir_all(dir).ok();
    }
}
