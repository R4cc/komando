//! Serial Sessions (ADR 0021): a terminal on a Serial Port.
//!
//! The port is opened on a thread of its own, which then writes what is typed and carries out
//! Send break and new settings; a second thread reads the port and parses what arrives into
//! the grid, like the SSH and PTY readers do.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::ssh::{ConnectLog, LogKind, Output};
use super::{CLOSED_BY_USER, EventProxy, InputSink, SessionEvent, SharedTerm, Status};
use crate::serial::{self, SerialConfig, short_name};

/// What the Session's thread is asked to do.
pub enum Command {
    Input(Vec<u8>),
    Break,
    Configure(SerialConfig),
    /// End it for a new connection in the same terminal, without saying it disconnected.
    Replace,
    Close,
    /// The reader stopped: the port went away or failed.
    Ended(String),
}

/// The tag of Komando's own lines in a Serial Session's output.
const TAG: &str = "Serial";

/// Why a Session ended when its cable was pulled out, so the workspace knows to reconnect it
/// when the cable comes back.
pub const UNPLUGGED: &str = "The cable was unplugged.";

/// Why a Session of a Saved Serial Port hasn't opened: its cable isn't plugged in. It opens
/// once it is.
pub const NOT_PLUGGED_IN: &str = "The cable isn't plugged in.";

/// A Session of a port whose cable isn't plugged in: it says so, and waits.
pub fn wait_for_cable(port: &str, term: SharedTerm, proxy: EventProxy) {
    let log = ConnectLog::new(term, proxy.clone()).tagged(TAG);
    log.line(LogKind::Warn, &format!("{NOT_PLUGGED_IN} It was last on {}.", short_name(port)));
    log.line(LogKind::Step, "Plug it in to connect");
    proxy.send(SessionEvent::Status(Status::Disconnected(NOT_PLUGGED_IN.into())));
}

/// Open `port` with `config` and run its Session in `term`.
pub fn spawn(port: String, config: SerialConfig, term: SharedTerm, proxy: EventProxy) -> InputSink {
    let (tx, rx) = channel();
    let sink = InputSink::Serial(tx.clone());
    proxy.set_responder(sink.clone());
    let name = format!("serial {}", short_name(&port));
    let (log_term, log_proxy) = (term.clone(), proxy.clone());
    let spawned = std::thread::Builder::new().name(name).spawn(move || run(port, config, term, proxy, tx, rx));
    if let Err(err) = spawned {
        log::error!("Could not start the serial port's thread: {err}");
        // Nothing runs the Session: say it ended rather than leave it connecting.
        let reason = format!("Couldn't start the Serial Session: {err}");
        let log = ConnectLog::new(log_term, log_proxy.clone()).tagged(TAG);
        log.line(LogKind::Fail, &reason);
        log.line(LogKind::Step, "Press Enter to retry");
        log_proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
    }
    sink
}

fn run(name: String, mut config: SerialConfig, term: SharedTerm, proxy: EventProxy, tx: Sender<Command>, rx: Receiver<Command>) {
    proxy.send(SessionEvent::Status(Status::Connecting));
    let log = ConnectLog::new(term.clone(), proxy.clone()).tagged(TAG);
    let short = short_name(&name).to_string();
    log.line(LogKind::Step, &format!("Opening {short} at {}", config.summary()));
    let mut port = match serial::open(&name, &config) {
        Ok(port) => port,
        Err(reason) => {
            log.line(LogKind::Fail, &reason);
            log.line(LogKind::Step, "Press Enter to retry");
            proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
            return;
        }
    };
    let reader = match port.try_clone_native() {
        Ok(reader) => reader,
        Err(err) => {
            let reason = format!("Couldn't read {short}: {}", err.description);
            log.line(LogKind::Fail, &reason);
            log.line(LogKind::Step, "Press Enter to retry");
            proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
            return;
        }
    };
    log.clear();
    log.shell_opened();

    let output = Arc::new(Mutex::new(Output::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let implicit_cr = Arc::new(AtomicBool::new(config.implicit_cr));
    {
        let (output, stop, implicit_cr, term, reader_proxy, port_name) = (output.clone(), stop.clone(), implicit_cr.clone(), term.clone(), proxy.clone(), name.clone());
        let read = move || read_port(reader, port_name, output, stop, implicit_cr, term, reader_proxy, tx);
        // Connected only once something reads the port.
        if let Err(err) = std::thread::Builder::new().name(format!("serial {short} reader")).spawn(read) {
            log::error!("Could not start the serial port's reader: {err}");
            let reason = format!("Couldn't read {short}: {err}");
            log.ended(LogKind::Fail, &reason);
            log.line(LogKind::Step, "Press Enter to reconnect");
            proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
            return;
        }
    }
    proxy.send(SessionEvent::Status(Status::Connected));

    // What arrived while a write waited: handled next, in order.
    let mut pending = VecDeque::new();
    let reason = loop {
        // Closed or replaced while a write waited: what was typed before that isn't sent (a
        // port held back by flow control would keep it open).
        if let Some(stop) = pending.iter().position(|c| matches!(c, Command::Close | Command::Replace | Command::Ended(_))) {
            pending.drain(..stop);
        }
        let command = match pending.pop_front() {
            Some(command) => command,
            None => match rx.recv() {
                Ok(command) => command,
                Err(_) => break None,
            },
        };
        match command {
            Command::Input(bytes) => {
                if config.local_echo {
                    output.lock().unwrap().feed(&term, &proxy, &SerialConfig::echo(&bytes));
                }
                let bytes = config.translate_input(&bytes);
                if let Err(err) = write(&mut port, &bytes, config.paste_delay_ms, &rx, &mut pending) {
                    break Some(gone(&name, &err));
                }
            }
            Command::Break => {
                use serialport::SerialPort as _;
                let sent = port.set_break().and_then(|()| {
                    std::thread::sleep(serial::BREAK);
                    port.clear_break()
                });
                match sent {
                    Ok(()) => log_note(&output, &term, &proxy, LogKind::Good, "Break sent"),
                    Err(err) => log_note(&output, &term, &proxy, LogKind::Warn, &format!("Couldn't send a break: {}", err.description)),
                }
            }
            Command::Configure(new) => match serial::configure(&mut port, &new) {
                Ok(()) => {
                    config = new;
                    implicit_cr.store(new.implicit_cr, Ordering::Relaxed);
                    log_note(&output, &term, &proxy, LogKind::Good, &format!("Now at {}", new.summary()));
                }
                Err(err) => log_note(&output, &term, &proxy, LogKind::Warn, &format!("Couldn't change the settings: {}", err.description)),
            },
            Command::Replace => break None,
            Command::Close => break Some(CLOSED_BY_USER.to_string()),
            Command::Ended(reason) => break Some(reason),
        }
    };
    stop.store(true, Ordering::Relaxed);
    // The port closes as both threads drop their handles: the reader within its read timeout.
    drop(port);
    let Some(reason) = reason else { return };
    let kind = if reason == CLOSED_BY_USER { LogKind::Step } else { LogKind::Fail };
    log.ended(kind, &reason);
    log.line(LogKind::Step, "Press Enter to reconnect");
    proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
}

/// Write what was typed. A paste of several lines pauses after each one when asked. What is
/// asked meanwhile waits in `pending`; closing or replacing the Session stops the write.
fn write(port: &mut serial::Port, bytes: &[u8], paste_delay_ms: u32, rx: &Receiver<Command>, pending: &mut VecDeque<Command>) -> std::io::Result<()> {
    let chunks = if paste_delay_ms == 0 { vec![bytes] } else { paste_lines(bytes) };
    let pause = Duration::from_millis(paste_delay_ms.into());
    for (i, chunk) in chunks.iter().enumerate() {
        if !send(port, chunk, rx, pending)? {
            return Ok(());
        }
        if i + 1 < chunks.len() {
            port.flush()?;
            if !wait(rx, pending, pause) {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// `bytes` split after each line ending (`\r\n`, `\r` or `\n`), so a paste pauses after a
/// whole line ending: a CR-LF Enter is never split between two lines.
fn paste_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => i += 2,
            b'\r' | b'\n' => i += 1,
            _ => {
                i += 1;
                continue;
            }
        }
        lines.push(&bytes[start..i]);
        start = i;
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    if lines.is_empty() {
        lines.push(bytes);
    }
    lines
}

/// Write all of `bytes`, however long flow control holds the port back. `false` when the
/// Session is closed or replaced meanwhile.
fn send(port: &mut serial::Port, mut bytes: &[u8], rx: &Receiver<Command>, pending: &mut VecDeque<Command>) -> std::io::Result<bool> {
    while !bytes.is_empty() {
        match port.write(bytes) {
            // On Windows, a write that timed out succeeds with nothing written.
            Ok(0) if cfg!(windows) => {
                if !wait(rx, pending, Duration::ZERO) {
                    return Ok(false);
                }
            }
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            // Held back (XOFF, CTS low) for longer than the port's timeout: keep at it.
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                if !wait(rx, pending, Duration::ZERO) {
                    return Ok(false);
                }
            }
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

/// Take what is asked for `timeout`, keeping it for later. `false` when that ends the write:
/// the Session is closed or replaced, or its port went away.
fn wait(rx: &Receiver<Command>, pending: &mut VecDeque<Command>, timeout: Duration) -> bool {
    let until = std::time::Instant::now() + timeout;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        let command = if left.is_zero() { rx.try_recv().ok() } else { rx.recv_timeout(left).ok() };
        // Time's up, nothing more is waiting (or the Session's end dropped the sender).
        let Some(command) = command else { return true };
        let stops = matches!(command, Command::Close | Command::Replace | Command::Ended(_));
        pending.push_back(command);
        if stops {
            return false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_port(
    mut reader: serial::Port,
    name: String,
    output: Arc<Mutex<Output>>,
    stop: Arc<AtomicBool>,
    implicit_cr: Arc<AtomicBool>,
    term: SharedTerm,
    proxy: EventProxy,
    tx: Sender<Command>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut scratch = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match reader.read(&mut buf) {
            Ok(0) => {
                // A port that reads nothing without waiting is gone (Linux, once unplugged).
                if !present(&name) {
                    let _ = tx.send(Command::Ended(UNPLUGGED.into()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(n) => {
                let config = SerialConfig { implicit_cr: implicit_cr.load(Ordering::Relaxed), ..Default::default() };
                let bytes = config.translate_output_into(&buf[..n], &mut scratch);
                output.lock().unwrap().feed(&term, &proxy, bytes);
            }
            Err(err) if matches!(err.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock) => {
                output.lock().unwrap().flush(&term, &proxy);
            }
            Err(err) => {
                if !stop.load(Ordering::Relaxed) {
                    let _ = tx.send(Command::Ended(gone(&name, &err)));
                }
                return;
            }
        }
    }
}

/// Why reading or writing the port failed: unplugged, when it is no longer there. The error
/// can come before the system has taken the port away, so it is given a moment.
fn gone(name: &str, err: &std::io::Error) -> String {
    let still_there = present(name) && {
        std::thread::sleep(Duration::from_millis(500));
        present(name)
    };
    if still_there { format!("{} stopped working: {err}", short_name(name)) } else { UNPLUGGED.to_string() }
}

/// Whether the port is still on this PC: any port the system lists, Bluetooth too.
fn present(name: &str) -> bool {
    if cfg!(windows) {
        serialport::available_ports().map_or(true, |ports| ports.iter().any(|port| serial::same_port(&port.port_name, name)))
    } else {
        std::path::Path::new(name).exists()
    }
}

/// A line about the connection, between the device's output: on a line of its own, below
/// whatever the device printed last.
fn log_note(output: &Mutex<Output>, term: &SharedTerm, proxy: &EventProxy, kind: LogKind, text: &str) {
    let mut output = output.lock().unwrap();
    let at_start = term.lock().grid().cursor.point.column.0 == 0;
    let line = super::ssh::note_line(Some(TAG), kind, text);
    let text = if at_start { line } else { format!("\r\n{line}") };
    output.feed(term, proxy, text.as_bytes());
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::fd::FromRawFd as _;
    use std::time::Instant;

    use super::*;

    /// A port on a pseudo-terminal, and the device's end of it.
    fn port() -> (serial::Port, std::fs::File) {
        let (mut device, mut line) = (0, 0);
        // SAFETY: openpty writes two descriptors it opened; the names and sizes may be null.
        assert_eq!(unsafe { libc::openpty(&mut device, &mut line, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) }, 0);
        // ttyname_r, not ttyname: tests run in parallel, and ttyname's one static buffer can be
        // overwritten by another test's call mid-read.
        let mut buf = [0 as libc::c_char; 128];
        // SAFETY: `line` is open and `buf` is writable for its length.
        assert_eq!(unsafe { libc::ttyname_r(line, buf.as_mut_ptr(), buf.len()) }, 0);
        // SAFETY: ttyname_r succeeded, so `buf` holds a NUL-terminated name.
        let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
        // SAFETY: both were just opened; the line's own descriptor closes here, the port has its own.
        let (device, _) = unsafe { (std::fs::File::from_raw_fd(device), std::fs::File::from_raw_fd(line)) };
        (serial::open(&name, &SerialConfig::default()).unwrap_or_else(|err| panic!("opening {name}: {err}")), device)
    }

    #[test]
    fn a_paste_splits_after_whole_line_endings() {
        assert_eq!(paste_lines(b"a\r\nb\r\n"), [&b"a\r\n"[..], b"b\r\n"]);
        assert_eq!(paste_lines(b"a\rb\nc"), [&b"a\r"[..], b"b\n", b"c"]);
        assert_eq!(paste_lines(b"a\n\rb"), [&b"a\n"[..], b"\r", b"b"]);
        assert_eq!(paste_lines(b"one line"), [&b"one line"[..]]);
    }

    #[test]
    fn a_paste_pauses_after_each_line_and_arrives_whole() {
        let (mut port, mut device) = port();
        let (_tx, rx) = channel();
        let mut pending = VecDeque::new();
        let started = Instant::now();
        write(&mut port, b"conf t\rhostname core\rend\r", 50, &rx, &mut pending).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100), "two pauses between three lines");
        let mut got = vec![];
        let mut buf = [0; 64];
        while got.len() < 25 {
            let n = device.read(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, b"conf t\rhostname core\rend\r");
    }

    #[test]
    fn closing_stops_a_slow_paste_and_typing_waits_its_turn() {
        let (mut port, _device) = port();
        let (tx, rx) = channel();
        tx.send(Command::Input(b"x".to_vec())).unwrap();
        tx.send(Command::Close).unwrap();
        let mut pending = VecDeque::new();
        let started = Instant::now();
        write(&mut port, b"a\rb\rc\rd\r", 5000, &rx, &mut pending).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(pending.pop_front(), Some(Command::Input(_))));
        assert!(matches!(pending.pop_front(), Some(Command::Close)));
    }
}
