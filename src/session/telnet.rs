//! Telnet Sessions (ADR 0022): a Host's terminal over Telnet, for switches, routers, console
//! servers and other devices without SSH.
//!
//! The connection runs on the SSH runtime's workers like an SSH Session, and its output goes
//! straight into the terminal parser there. Telnet's own commands (RFC 854) are taken out of
//! the stream on the way: Komando lets the server echo and asks it to send characters as they
//! come (Suppress Go Ahead), says its terminal type (RFC 1091) and window size (NAWS, RFC
//! 1073), and takes 8-bit data when the server offers it (RFC 856). Everything else is
//! refused. Nothing is encrypted, and the device's own login prompt is how it signs in.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use anyhow::Result;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;

use super::ssh::{ConnectLog, INPUT_COALESCE_MAX, LogKind, Output, ResizeCoalescer};
use super::{CLOSED_BY_USER, EventProxy, GridSize, InputSink, SessionEvent, SharedTerm, Status};

/// What the Session's task is asked to do.
pub enum Command {
    Input(Vec<u8>),
    /// The terminal's answers to what programs asked it, sent like input.
    Replies(super::Replies),
    Resize(GridSize),
    /// Send a break (Telnet's BRK), as a serial line's break: console servers pass it on.
    Break,
    Close,
    /// End without a word: a new connection is taking this terminal over (Reconnect).
    Replace,
}

/// Everything a connection needs, resolved on the UI thread before it starts.
pub struct Target {
    pub name: String,
    pub address: String,
    pub port: u16,
    /// The Host has Jump Hosts, which Telnet doesn't go through: the log says so.
    pub skips_jump_hosts: bool,
    /// An automatic retry after the connection was lost (see `ssh::Target::retry`).
    pub retry: bool,
}

/// The tag of Komando's own lines in a Telnet Session's output.
const TAG: &str = "Telnet";

/// How the loop ends on `Command::Replace`.
const REPLACED: &str = "Replaced by a new connection.";

/// The reason when the server ended the connection.
const CLOSED_BY_HOST: &str = "The host closed the connection.";

/// How long reaching the Host may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// What Komando says its terminal is when the server asks (RFC 1091 sends it in capitals).
const TERMINAL_TYPE: &[u8] = b"XTERM-256COLOR";

// Telnet commands (RFC 854).
const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const BRK: u8 = 243;
const SE: u8 = 240;

// Options.
const BINARY: u8 = 0;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

/// TTYPE's subnegotiation: the server asks (SEND), the client answers (IS).
const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;

/// How much of the answers to the server's commands may wait to be sent before no more of them are
/// read: a server that asks without end and never reads mustn't fill the memory.
const MAX_ANSWERS: usize = 64 * 1024;

/// The longest subnegotiation kept: Komando only reads TTYPE SEND, a few bytes long.
const MAX_SUBNEGOTIATION: usize = 256;

/// One option on one side of the connection: in effect, and whether Komando asked for it and
/// waits for the answer, so an answer is not answered again (RFC 854's loop rule).
#[derive(Debug, Clone, Copy, Default)]
struct Opt {
    on: bool,
    asked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    /// After a CR in NVT data: a NUL after it is padding.
    Cr,
    Iac,
    /// After IAC WILL, WONT, DO or DONT: the option comes next.
    Verb(u8),
    Sub,
    SubIac,
}

/// Telnet's side of the stream: takes commands out of what the server sends and answers them,
/// and puts what is typed into Telnet's form. Bytes in, bytes out: the connection is the
/// caller's.
pub(crate) struct Nvt {
    state: State,
    sub: Vec<u8>,
    /// Options Komando performs (the server says DO or DONT).
    ours: [Opt; 256],
    /// Options the server performs (it says WILL or WONT).
    theirs: [Opt; 256],
    /// The window size, sent whenever NAWS is in effect.
    size: (u16, u16),
}

impl Nvt {
    pub(crate) fn new(cols: u16, rows: u16) -> Self {
        Self { state: State::Data, sub: vec![], ours: [Opt::default(); 256], theirs: [Opt::default(); 256], size: (cols, rows) }
    }

    /// What Komando asks for as it connects, as PuTTY and other clients do: the server is to
    /// echo and send as it goes, and may ask for the window size and terminal type.
    pub(crate) fn start(&mut self) -> Vec<u8> {
        let mut out = vec![];
        for option in [NAWS, TTYPE, SGA] {
            self.ours[option as usize].asked = true;
            out.extend_from_slice(&[IAC, WILL, option]);
        }
        for option in [ECHO, SGA] {
            self.theirs[option as usize].asked = true;
            out.extend_from_slice(&[IAC, DO, option]);
        }
        out
    }

    /// Typed characters are shown by Komando itself while the server doesn't echo them.
    pub(crate) fn local_echo(&self) -> bool {
        !self.theirs[ECHO as usize].on
    }

    /// Take `input` from the server: its data goes to `data`, the answers to its commands to
    /// `reply`. A command split between reads is carried over to the next.
    pub(crate) fn receive(&mut self, input: &[u8], data: &mut Vec<u8>, reply: &mut Vec<u8>) {
        data.reserve(input.len());
        let mut i = 0;
        while i < input.len() {
            // Fast path: bulk-copy spans of plain data up to the next IAC (or CR in NVT mode).
            if self.state == State::Data {
                let binary = self.theirs[BINARY as usize].on;
                let rest = &input[i..];
                let special = if binary {
                    rest.iter().position(|&b| b == IAC)
                } else {
                    rest.iter().position(|&b| b == IAC || b == b'\r')
                };
                match special {
                    None => {
                        data.extend_from_slice(rest);
                        return;
                    }
                    Some(offset) => {
                        if offset > 0 {
                            data.extend_from_slice(&rest[..offset]);
                        }
                        let byte = rest[offset];
                        i += offset + 1;
                        self.state = if byte == IAC {
                            State::Iac
                        } else {
                            data.push(b'\r');
                            State::Cr
                        };
                        continue;
                    }
                }
            }
            let byte = input[i];
            i += 1;
            self.state = match self.state {
                State::Data => unreachable!(),
                // A NUL after CR is padding (RFC 854); anything else is data of its own.
                State::Cr if byte == 0 => State::Data,
                State::Cr => self.data(byte, data),
                State::Iac => match byte {
                    IAC => {
                        data.push(IAC);
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Verb(byte),
                    SB => {
                        self.sub.clear();
                        State::Sub
                    }
                    // NOP, Data Mark, Go Ahead, Are You There and the like: nothing to do.
                    _ => State::Data,
                },
                State::Verb(verb) => {
                    self.negotiate(verb, byte, reply);
                    State::Data
                }
                State::Sub if byte == IAC => State::SubIac,
                State::Sub => {
                    if self.sub.len() < MAX_SUBNEGOTIATION {
                        self.sub.push(byte);
                    }
                    State::Sub
                }
                State::SubIac if byte == IAC => {
                    if self.sub.len() < MAX_SUBNEGOTIATION {
                        self.sub.push(IAC);
                    }
                    State::Sub
                }
                // SE ends it; anything else ends a malformed one all the same.
                State::SubIac => {
                    self.subnegotiation(reply);
                    State::Data
                }
            };
        }
    }

    fn data(&self, byte: u8, data: &mut Vec<u8>) -> State {
        match byte {
            IAC => State::Iac,
            b'\r' if !self.theirs[BINARY as usize].on => {
                data.push(byte);
                State::Cr
            }
            _ => {
                data.push(byte);
                State::Data
            }
        }
    }

    /// The server's WILL, WONT, DO or DONT for `option`, answered as RFC 854 asks: only a
    /// change is answered, so the two sides never go back and forth.
    fn negotiate(&mut self, verb: u8, option: u8, reply: &mut Vec<u8>) {
        let (side, accepted, yes, no) = match verb {
            WILL | WONT => (&mut self.theirs[option as usize], matches!(option, BINARY | ECHO | SGA), DO, DONT),
            _ => (&mut self.ours[option as usize], matches!(option, BINARY | SGA | TTYPE | NAWS), WILL, WONT),
        };
        let asked = std::mem::take(&mut side.asked);
        match verb {
            WILL | DO if side.on => {}
            WILL | DO if accepted => {
                side.on = true;
                if !asked {
                    reply.extend_from_slice(&[IAC, yes, option]);
                }
                if verb == DO && option == NAWS {
                    self.window_size(reply);
                }
            }
            WILL | DO => {
                if !asked {
                    reply.extend_from_slice(&[IAC, no, option]);
                }
            }
            // WONT or DONT: the option ends, which is acknowledged if it was on.
            _ if side.on => {
                side.on = false;
                reply.extend_from_slice(&[IAC, no, option]);
            }
            _ => {}
        }
    }

    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        if self.sub.as_slice() == [TTYPE, TTYPE_SEND] && self.ours[TTYPE as usize].on {
            reply.extend_from_slice(&[IAC, SB, TTYPE, TTYPE_IS]);
            reply.extend_from_slice(TERMINAL_TYPE);
            reply.extend_from_slice(&[IAC, SE]);
        }
    }

    /// The window has a new size: tell the server, once it has asked to be told.
    pub(crate) fn resize(&mut self, cols: u16, rows: u16) -> Vec<u8> {
        let mut out = vec![];
        if self.size != (cols, rows) {
            self.size = (cols, rows);
            self.window_size(&mut out);
        }
        out
    }

    fn window_size(&self, out: &mut Vec<u8>) {
        if !self.ours[NAWS as usize].on {
            return;
        }
        let (cols, rows) = self.size;
        out.extend_from_slice(&[IAC, SB, NAWS]);
        for byte in [cols.to_be_bytes(), rows.to_be_bytes()].into_iter().flatten() {
            // 255 in a size is doubled, like any IAC in a subnegotiation.
            if byte == IAC {
                out.push(IAC);
            }
            out.push(byte);
        }
        out.extend_from_slice(&[IAC, SE]);
    }

    /// What is typed, as Telnet sends it: IAC doubled, and Enter (CR) as Telnet's end of
    /// line, CR LF, unless Komando sends 8-bit data, where a CR stands for itself. Borrows
    /// `input` without allocating when no byte needs escaping.
    pub(crate) fn send<'a>(&self, input: &'a [u8]) -> Cow<'a, [u8]> {
        let binary = self.ours[BINARY as usize].on;
        let needs_escape = input.iter().enumerate().any(|(index, &byte)| {
            byte == IAC || (!binary && byte == b'\r' && input.get(index + 1) != Some(&b'\n'))
        });
        if !needs_escape {
            return Cow::Borrowed(input);
        }
        let mut out = Vec::with_capacity(input.len() + 2);
        for (index, &byte) in input.iter().enumerate() {
            out.push(byte);
            match byte {
                IAC => out.push(IAC),
                b'\r' if !binary && input.get(index + 1) != Some(&b'\n') => out.push(b'\n'),
                _ => {}
            }
        }
        Cow::Owned(out)
    }
}

/// Connect to the Host's Telnet server and run its Session in `term`.
pub fn spawn(target: Target, size: GridSize, term: SharedTerm, proxy: EventProxy) -> InputSink {
    let (tx, rx) = mpsc::unbounded_channel();
    let sink = InputSink::Telnet(tx);
    proxy.set_responder(sink.clone());
    super::ssh::runtime().spawn(async move {
        proxy.send(SessionEvent::Status(Status::Connecting));
        let log = ConnectLog::new(term.clone(), proxy.clone()).tagged(TAG);
        let (reason, kind, lost) = match run(target, size, &term, &proxy, &log, rx).await {
            Ok(reason) if reason == REPLACED => return,
            Ok(reason) => (reason, LogKind::Step, false),
            Err(err) => {
                let reason = format!("{err:#}");
                if !log.is_shell_open() {
                    log.line(LogKind::Fail, &reason);
                }
                (reason, LogKind::Fail, super::is_lost(&err))
            }
        };
        if log.is_shell_open() {
            log.ended(kind, &reason);
            log.line(LogKind::Step, "Press Enter to reconnect");
        } else if kind == LogKind::Fail {
            log.line(LogKind::Step, "Press Enter to retry");
        } else {
            log.line(kind, &format!("Disconnected: {reason}"));
            log.line(LogKind::Step, "Press Enter to reconnect");
        }
        if lost {
            proxy.send(SessionEvent::Lost);
        }
        proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
    });
    sink
}

/// Why the Session ended: a reason for an end the user asked for or the server made, an error
/// for a failure.
async fn run(
    target: Target,
    size: GridSize,
    term: &SharedTerm,
    proxy: &EventProxy,
    log: &ConnectLog,
    mut commands: mpsc::UnboundedReceiver<Command>,
) -> Result<String> {
    let at = format!("{}:{}", target.address, target.port);
    let described = if target.name.is_empty() || target.name == target.address { at.clone() } else { format!("{} ({at})", target.name) };
    if target.retry {
        log.erase_earlier();
    }
    log.line(LogKind::Step, &format!("Connecting to {described}"));
    if target.skips_jump_hosts {
        log.line(LogKind::Warn, "Telnet connects straight to the host: its jump hosts are for SSH only");
    }
    let connect = tokio::time::timeout(CONNECT_TIMEOUT, super::ssh::open_tcp(&target.address, target.port));
    let stream = tokio::select! {
        connected = connect => connected
            .map_err(|_| super::Lost(format!("{}{at}", super::TIMED_OUT)))?
            .map_err(|err| super::Lost(format!("Couldn't connect to {at}: {err}")))?,
        // Closed or replaced while connecting.
        ended = until_ended(&mut commands) => return Ok(ended),
    };
    log.clear();
    log.shell_opened();
    proxy.send(SessionEvent::Status(Status::Connected));

    let (mut reader, mut writer) = stream.into_split();
    // The pane may have been laid out at another size while connecting.
    let size = proxy.size().unwrap_or(size);
    let mut nvt = Nvt::new(size.cols, size.rows);
    let dropped = |err: std::io::Error| anyhow::Error::new(super::Lost(format!("The connection dropped: {err}")));
    let mut output = Output::default();
    let mut buf = vec![0u8; 16 * 1024];
    let mut data = Vec::new();
    // On its way to the server, up to `sent` of it gone already. Written alongside reading, so
    // output still shows while a paste crawls into a slow console.
    let (mut outgoing, mut sent) = (nvt.start(), 0);
    // How much of it was typed: what comes after answers the server (see `MAX_ANSWERS`).
    let mut typed = outgoing.len();
    // Asked for while something was being sent: handled next, in order.
    let mut queued = std::collections::VecDeque::new();
    let mut resizer = ResizeCoalescer::new(size);
    let reason = loop {
        let sync_deadline = output.sync_deadline();
        let resize_deadline = resizer.deadline();
        let sending = sent < outgoing.len();
        tokio::select! {
            read = reader.read(&mut buf), if outgoing.len() <= typed + MAX_ANSWERS => match read {
                Ok(0) => {
                    output.flush(term, proxy);
                    break CLOSED_BY_HOST.to_string();
                }
                Ok(n) => {
                    data.clear();
                    nvt.receive(&buf[..n], &mut data, &mut outgoing);
                    if !data.is_empty() {
                        output.feed(term, proxy, &data);
                    }
                    if data.capacity() > 16 * 1024 {
                        data.clear();
                        data.shrink_to(4 * 1024);
                    }
                }
                Err(err) => {
                    output.flush(term, proxy);
                    return Err(dropped(err));
                }
            },
            written = writer.write(&outgoing[sent..]), if sending => {
                sent += match written.map_err(dropped)? {
                    0 => return Err(dropped(std::io::ErrorKind::WriteZero.into())),
                    n => n,
                };
                if sent == outgoing.len() {
                    outgoing.clear();
                    outgoing.shrink_to(4 * 1024);
                    (sent, typed) = (0, 0);
                }
            }
            command = async {
                if !sending && let Some(command) = queued.pop_front() { Some(command) } else { commands.recv().await }
            } => match command {
                Some(Command::Replace) => break REPLACED.to_string(),
                Some(Command::Close) | None => break CLOSED_BY_USER.to_string(),
                Some(other) if sending => queued.push_back(other),
                Some(Command::Replies(replies)) => {
                    outgoing.extend_from_slice(&nvt.send(&super::take_replies(&replies)));
                    typed = outgoing.len();
                }
                Some(Command::Input(mut bytes)) => {
                    // Flush any coalesced resize first so the host sees the latest size before typing.
                    if let Some(apply) = resizer.flush(Instant::now()) {
                        outgoing.extend(nvt.resize(apply.cols, apply.rows));
                    }
                    drain_queued_input(&mut bytes, &mut queued, &mut commands);
                    if nvt.local_echo() {
                        output.feed(term, proxy, &crate::serial::SerialConfig::echo(&bytes));
                    }
                    outgoing.extend_from_slice(&nvt.send(&bytes));
                    typed = outgoing.len();
                }
                Some(Command::Resize(mut new_size)) => {
                    drain_queued_resizes(&mut new_size, &mut queued, &mut commands);
                    if let Some(apply) = resizer.request(new_size, Instant::now()) {
                        outgoing.extend(nvt.resize(apply.cols, apply.rows));
                        typed = outgoing.len();
                    }
                }
                Some(Command::Break) => {
                    outgoing.extend_from_slice(&[IAC, BRK]);
                    typed = outgoing.len();
                    note(&mut output, term, proxy, LogKind::Good, "Break sent");
                }
            },
            _ = sleep_until(sync_deadline), if sync_deadline.is_some() => output.flush(term, proxy),
            _ = sleep_until(resize_deadline), if !sending && resize_deadline.is_some() => {
                if let Some(apply) = resizer.take_due(Instant::now()) {
                    outgoing.extend(nvt.resize(apply.cols, apply.rows));
                    typed = outgoing.len();
                }
            }
        }
    };
    // What was typed just before, as far as it goes out at once.
    let _ = writer.try_write(&outgoing[sent..]);
    // Said goodbye properly where the server still listens; a server that stopped answering
    // doesn't hold the tab.
    let _ = tokio::time::timeout(Duration::from_secs(2), writer.shutdown()).await;
    Ok(reason)
}

/// Merge any consecutive `Command::Input` already waiting in `queued` or `commands` into
/// `bytes`, preserving the exact order of all other commands and adding zero delay.
fn drain_queued_input(
    bytes: &mut Vec<u8>,
    queued: &mut std::collections::VecDeque<Command>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) {
    while bytes.len() < INPUT_COALESCE_MAX {
        if let Some(front) = queued.front() {
            let Command::Input(more) = front else { break };
            if bytes.len() + more.len() > INPUT_COALESCE_MAX {
                break;
            }
            if let Some(Command::Input(more)) = queued.pop_front() {
                bytes.extend_from_slice(&more);
            }
            continue;
        }
        match commands.try_recv() {
            Ok(Command::Input(more)) if bytes.len() + more.len() <= INPUT_COALESCE_MAX => {
                bytes.extend_from_slice(&more);
            }
            Ok(other) => {
                queued.push_back(other);
                break;
            }
            Err(_) => break,
        }
    }
}

/// Collapse any consecutive `Command::Resize` already waiting in `queued` or `commands` into
/// the latest size, preserving all other commands in order.
fn drain_queued_resizes(
    latest: &mut GridSize,
    queued: &mut std::collections::VecDeque<Command>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) {
    loop {
        if let Some(front) = queued.front() {
            let Command::Resize(next) = front else { break };
            *latest = *next;
            queued.pop_front();
            continue;
        }
        match commands.try_recv() {
            Ok(Command::Resize(next)) => *latest = next,
            Ok(other) => {
                queued.push_back(other);
                break;
            }
            Err(_) => break,
        }
    }
}

/// Wait for the Session to be closed or replaced, ignoring what is typed meanwhile.
async fn until_ended(commands: &mut mpsc::UnboundedReceiver<Command>) -> String {
    loop {
        match commands.recv().await {
            Some(Command::Replace) => return REPLACED.to_string(),
            Some(Command::Close) | None => return CLOSED_BY_USER.to_string(),
            Some(_) => {}
        }
    }
}

async fn sleep_until(deadline: Option<std::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

/// A line about the connection between the device's output, on a line of its own.
fn note(output: &mut Output, term: &SharedTerm, proxy: &EventProxy, kind: LogKind, text: &str) {
    let at_start = term.lock().grid().cursor.point.column.0 == 0;
    let line = super::ssh::note_line(Some(TAG), kind, text);
    let text = if at_start { line } else { format!("\r\n{line}") };
    output.feed(term, proxy, text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(nvt: &mut Nvt, input: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut data, mut reply) = (vec![], vec![]);
        nvt.receive(input, &mut data, &mut reply);
        (data, reply)
    }

    /// The server's answers to what Komando asks for as it connects.
    fn agreed() -> Nvt {
        let mut nvt = Nvt::new(80, 24);
        nvt.start();
        let (_, reply) = receive(&mut nvt, &[IAC, WILL, ECHO, IAC, WILL, SGA, IAC, DO, SGA, IAC, DO, TTYPE]);
        assert!(reply.is_empty(), "answers to Komando's own requests aren't answered again: {reply:?}");
        nvt
    }

    #[test]
    fn it_asks_for_echo_and_offers_its_size_and_terminal_type() {
        let start = Nvt::new(80, 24).start();
        assert_eq!(start, [IAC, WILL, NAWS, IAC, WILL, TTYPE, IAC, WILL, SGA, IAC, DO, ECHO, IAC, DO, SGA]);
    }

    #[test]
    fn data_passes_through_with_commands_taken_out() {
        let mut nvt = agreed();
        let (data, reply) = receive(&mut nvt, b"Username: \xff\xf1ok\xff\xffend");
        assert_eq!(data, b"Username: ok\xffend");
        assert!(reply.is_empty());
    }

    #[test]
    fn a_command_split_between_reads_is_carried_over() {
        let mut nvt = Nvt::new(80, 24);
        let (data, reply) = receive(&mut nvt, b"a\xff");
        assert_eq!((data.as_slice(), reply.as_slice()), (&b"a"[..], &[][..]));
        let (data, reply) = receive(&mut nvt, &[DO]);
        assert!(data.is_empty() && reply.is_empty());
        let (data, reply) = receive(&mut nvt, &[NAWS, b'b']);
        assert_eq!(data, b"b");
        assert_eq!(reply, [IAC, WILL, NAWS, IAC, SB, NAWS, 0, 80, 0, 24, IAC, SE]);
    }

    #[test]
    fn unknown_options_are_refused_once() {
        let mut nvt = Nvt::new(80, 24);
        let (_, reply) = receive(&mut nvt, &[IAC, DO, 39, IAC, WILL, 34, IAC, DONT, 39, IAC, WONT, 34]);
        // NEW-ENVIRON and LINEMODE: refused, and their withdrawal needs no answer.
        assert_eq!(reply, [IAC, WONT, 39, IAC, DONT, 34]);
    }

    #[test]
    fn echo_moves_to_the_server_and_back() {
        let mut nvt = Nvt::new(80, 24);
        nvt.start();
        assert!(nvt.local_echo(), "until the server says it echoes");
        receive(&mut nvt, &[IAC, WILL, ECHO]);
        assert!(!nvt.local_echo());
        let (_, reply) = receive(&mut nvt, &[IAC, WONT, ECHO]);
        assert_eq!(reply, [IAC, DONT, ECHO]);
        assert!(nvt.local_echo());
        // Komando never echoes for the server.
        let (_, reply) = receive(&mut nvt, &[IAC, DO, ECHO]);
        assert_eq!(reply, [IAC, WONT, ECHO]);
    }

    #[test]
    fn a_server_already_agreed_is_not_answered_again() {
        let mut nvt = agreed();
        let (_, reply) = receive(&mut nvt, &[IAC, WILL, ECHO, IAC, DO, SGA]);
        assert!(reply.is_empty());
    }

    #[test]
    fn the_terminal_type_is_given_when_asked() {
        let mut nvt = agreed();
        let (_, reply) = receive(&mut nvt, &[IAC, SB, TTYPE, TTYPE_SEND, IAC, SE]);
        assert_eq!(reply, [&[IAC, SB, TTYPE, TTYPE_IS][..], b"XTERM-256COLOR", &[IAC, SE]].concat());
    }

    #[test]
    fn the_window_size_follows_once_the_server_asks_for_it() {
        let mut nvt = Nvt::new(80, 24);
        nvt.start();
        assert!(nvt.resize(100, 30).is_empty(), "not before the server agrees");
        let (_, reply) = receive(&mut nvt, &[IAC, DO, NAWS]);
        assert_eq!(reply, [IAC, SB, NAWS, 0, 100, 0, 30, IAC, SE]);
        // 255 columns: the size's own 255 is doubled.
        assert_eq!(nvt.resize(255, 30), [IAC, SB, NAWS, 0, IAC, IAC, 0, 30, IAC, SE]);
        assert!(nvt.resize(255, 30).is_empty(), "unchanged");
    }

    #[test]
    fn enter_is_sent_as_crlf_and_iac_doubled() {
        let mut nvt = Nvt::new(80, 24);
        assert_eq!(nvt.send(b"show run\r").as_ref(), b"show run\r\n");
        assert_eq!(nvt.send(b"a\r\nb").as_ref(), b"a\r\nb");
        assert!(matches!(nvt.send(b"a\r\nb"), Cow::Borrowed(_)));
        assert_eq!(nvt.send(&[b'x', IAC]).as_ref(), [b'x', IAC, IAC]);
        // Sending 8-bit data, a CR is just a CR.
        receive(&mut nvt, &[IAC, DO, BINARY]);
        assert_eq!(nvt.send(b"ls\r").as_ref(), b"ls\r");
        assert!(matches!(nvt.send(b"ls\r"), Cow::Borrowed(_)));
    }

    #[test]
    fn padding_after_cr_is_dropped() {
        let mut nvt = Nvt::new(80, 24);
        let (data, _) = receive(&mut nvt, b"one\r\0two\r\nthree\r");
        assert_eq!(data, b"one\rtwo\r\nthree\r");
        let (data, _) = receive(&mut nvt, b"\0four");
        assert_eq!(data, b"four");
        // In 8-bit data, a NUL is data.
        receive(&mut nvt, &[IAC, WILL, BINARY]);
        let (data, _) = receive(&mut nvt, b"\r\0");
        assert_eq!(data, b"\r\0");
    }

    /// A Session against a Telnet server on this computer: the device's prompt shows, the
    /// window size and what is typed reach it in Telnet's form, and the server's goodbye
    /// ends the Session.
    #[test]
    fn a_session_signs_in_at_the_devices_prompt() {
        use std::io::{Read as _, Write as _};
        use std::time::Instant;

        use crate::session::{EventProxy, new_term, scrollback_text};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut got = vec![];
            let read_until = |socket: &mut std::net::TcpStream, got: &mut Vec<u8>, done: &dyn Fn(&[u8]) -> bool| {
                let mut buf = [0u8; 256];
                while !done(got) {
                    let n = socket.read(&mut buf).unwrap();
                    assert!(n > 0, "the client hung up early: {got:?}");
                    got.extend_from_slice(&buf[..n]);
                }
            };
            read_until(&mut socket, &mut got, &|got| got.len() >= 15);
            socket.write_all(&[IAC, WILL, ECHO, IAC, DO, NAWS]).unwrap();
            socket.write_all(b"login: ").unwrap();
            read_until(&mut socket, &mut got, &|got| got.ends_with(b"admin\r\n"));
            socket.write_all(b"\r\nSwitch>").unwrap();
            got
        });

        let (tx, mut events) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 40, rows: 5, cell_width: 8, cell_height: 16 };
        let term = new_term(size, 100, proxy.clone());
        let target = Target { name: "core-sw".into(), address: "127.0.0.1".into(), port, skips_jump_hosts: false, retry: false };
        let sink = spawn(target, size, term.clone(), proxy);

        let deadline = Instant::now() + Duration::from_secs(10);
        let screen = || scrollback_text(&*term.lock());
        let mut typed = false;
        let reason = loop {
            assert!(Instant::now() < deadline, "no end; the screen shows {:?}", screen());
            match events.try_recv() {
                Ok(SessionEvent::Status(Status::Disconnected(reason))) => break reason,
                Ok(_) => continue,
                // Nothing yet (or the Session went away, which the deadline catches).
                Err(_) => {}
            }
            if !typed && screen().contains("login:") {
                sink.write(b"admin\r".to_vec());
                typed = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let got = server.join().unwrap();
        assert_eq!(reason, CLOSED_BY_HOST);
        assert_eq!(&got[..15], Nvt::new(40, 5).start().as_slice());
        let naws = [IAC, SB, NAWS, 0, 40, 0, 5, IAC, SE];
        assert!(got.windows(naws.len()).any(|w| w == naws), "the window size: {got:?}");
        assert!(got.ends_with(b"admin\r\n"));
        let screen = screen();
        assert!(screen.contains("login:") && screen.contains("Switch>"), "{screen:?}");
        assert!(!screen.contains("admin"), "the server echoes, so Komando doesn't: {screen:?}");
        assert!(screen.contains("Disconnected: The host closed the connection."), "{screen:?}");
    }

    /// Regression: while a server took in a paste slowly, nothing it printed showed, as the
    /// Session only read again once all of it was sent.
    #[test]
    fn output_shows_while_a_paste_waits_to_be_sent() {
        use std::io::Write as _;
        use std::time::Instant;

        use crate::session::{EventProxy, new_term, scrollback_text};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut events) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 40, rows: 5, cell_width: 8, cell_height: 16 };
        let term = new_term(size, 100, proxy.clone());
        let target = Target { name: "core-sw".into(), address: "127.0.0.1".into(), port, skips_jump_hosts: false, retry: false };
        let sink = spawn(target, size, term.clone(), proxy);
        let shows = |text: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !scrollback_text(&*term.lock()).contains(text) {
                if Instant::now() > deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            true
        };

        // It never reads what is typed.
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(&[IAC, WILL, ECHO]).unwrap();
        socket.write_all(b"Switch#").unwrap();
        assert!(shows("Switch#"));
        // More than the system's buffers hold, in parts: Windows takes the first whole.
        for _ in 0..4 {
            sink.write(vec![b'x'; 4 * 1024 * 1024]);
        }
        std::thread::sleep(Duration::from_millis(200));
        socket.write_all(b"line 1 done").unwrap();
        assert!(shows("line 1 done"));

        // Closing doesn't wait for the paste either.
        sink.close();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(SessionEvent::Status(Status::Disconnected(reason))) = events.try_recv() {
                break assert_eq!(reason, CLOSED_BY_USER);
            }
            assert!(Instant::now() < deadline, "still open");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_long_subnegotiation_is_cut_short_without_harm() {
        let mut nvt = agreed();
        let mut input = vec![IAC, SB, 39];
        input.extend(std::iter::repeat_n(b'x', 10_000));
        input.extend_from_slice(&[IAC, SE]);
        input.extend_from_slice(b"after");
        let (data, reply) = receive(&mut nvt, &input);
        assert_eq!(data, b"after");
        assert!(reply.is_empty());
    }

    #[test]
    fn bulk_receive_matches_byte_by_byte_across_cr_iac_and_binary_mode() {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"banner line one\r\nline two\r\0after nul\r\r\0double cr ");
        payload.extend_from_slice(&[IAC, IAC, b'!', IAC, WILL, BINARY]);
        payload.extend_from_slice(b"binary\r\0kept");
        payload.extend_from_slice(&vec![b'z'; 4096]);
        payload.extend_from_slice(&[IAC, WONT, BINARY]);
        payload.extend_from_slice(b"nvt\r\0stripped");

        let mut bulk_nvt = agreed();
        let (bulk_data, bulk_reply) = receive(&mut bulk_nvt, &payload);

        let mut single_nvt = agreed();
        let (mut single_data, mut single_reply) = (Vec::new(), Vec::new());
        for byte in &payload {
            single_nvt.receive(std::slice::from_ref(byte), &mut single_data, &mut single_reply);
        }
        assert_eq!(bulk_data, single_data);
        assert_eq!(bulk_reply, single_reply);
    }

    #[test]
    fn queued_input_and_resizes_coalesce_in_order() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut queued = std::collections::VecDeque::new();
        tx.send(Command::Input(b"bc".to_vec())).unwrap();
        tx.send(Command::Input(b"de".to_vec())).unwrap();
        tx.send(Command::Break).unwrap();
        tx.send(Command::Input(b"after".to_vec())).unwrap();

        let mut bytes = b"a".to_vec();
        drain_queued_input(&mut bytes, &mut queued, &mut rx);
        assert_eq!(bytes, b"abcde");
        assert!(matches!(queued.pop_front(), Some(Command::Break)));

        let s1 = GridSize { cols: 80, rows: 24, cell_width: 8, cell_height: 16 };
        let s2 = GridSize { cols: 100, rows: 30, cell_width: 8, cell_height: 16 };
        let s3 = GridSize { cols: 120, rows: 40, cell_width: 8, cell_height: 16 };
        tx.send(Command::Resize(s2)).unwrap();
        tx.send(Command::Resize(s3)).unwrap();
        tx.send(Command::Close).unwrap();
        // Pop the remaining Input("after") first so the resizes are at the front.
        assert!(matches!(rx.try_recv(), Ok(Command::Input(_))));
        let mut latest = s1;
        drain_queued_resizes(&mut latest, &mut queued, &mut rx);
        assert_eq!(latest, s3);
        assert!(matches!(queued.pop_front(), Some(Command::Close)));
    }
}
