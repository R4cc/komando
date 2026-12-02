//! Serial Sessions (ADR 0021): a terminal on a Serial Port.
//!
//! The port is opened on a thread of its own, which then writes what is typed and carries out
//! Send break and new settings; a second thread reads the port and parses what arrives into
//! the grid, like the SSH and PTY readers do.

use std::io::{Read as _, Write as _};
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
    let spawned = std::thread::Builder::new().name(name).spawn(move || run(port, config, term, proxy, tx, rx));
    if let Err(err) = spawned {
        log::error!("Could not start the serial port's thread: {err}");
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
    proxy.send(SessionEvent::Status(Status::Connected));

    let output = Arc::new(Mutex::new(Output::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let implicit_cr = Arc::new(AtomicBool::new(config.implicit_cr));
    {
        let (output, stop, implicit_cr, term, proxy, port_name) = (output.clone(), stop.clone(), implicit_cr.clone(), term.clone(), proxy.clone(), name.clone());
        let read = move || read_port(reader, port_name, output, stop, implicit_cr, term, proxy, tx);
        if let Err(err) = std::thread::Builder::new().name(format!("serial {short} reader")).spawn(read) {
            log::error!("Could not start the serial port's reader: {err}");
        }
    }

    let reason = loop {
        let Ok(command) = rx.recv() else { break None };
        match command {
            Command::Input(bytes) => {
                if config.local_echo {
                    output.lock().unwrap().feed(&term, &proxy, &SerialConfig::echo(&bytes));
                }
                let bytes = config.translate_input(&bytes);
                if let Err(err) = write(&mut port, &bytes, config.paste_delay_ms) {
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

/// Write what was typed. A paste of several lines pauses after each one when asked.
fn write(port: &mut serial::Port, bytes: &[u8], paste_delay_ms: u32) -> std::io::Result<()> {
    let lines = bytes.iter().filter(|&&b| b == b'\r' || b == b'\n').count();
    if paste_delay_ms == 0 || lines < 2 {
        return port.write_all(bytes);
    }
    for line in bytes.split_inclusive(|&b| b == b'\r') {
        port.write_all(line)?;
        port.flush()?;
        std::thread::sleep(Duration::from_millis(paste_delay_ms.into()));
    }
    Ok(())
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
    let mut buf = vec![0u8; 4096];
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
                let bytes = config.translate_output(&buf[..n]);
                output.lock().unwrap().feed(&term, &proxy, &bytes);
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

/// Why reading or writing the port failed: unplugged, when it is no longer there.
fn gone(name: &str, err: &std::io::Error) -> String {
    if present(name) { format!("{} stopped working: {err}", short_name(name)) } else { UNPLUGGED.to_string() }
}

/// Whether the port is still on this PC.
fn present(name: &str) -> bool {
    if cfg!(windows) {
        serial::detect().iter().any(|port| serial::same_port(&port.name, name))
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
