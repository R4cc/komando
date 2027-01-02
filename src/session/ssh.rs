//! SSH Sessions with the embedded client (russh); see ADR 0002.
//!
//! Network bytes go straight into the terminal parser on a tokio worker. No local shell and
//! no ConPTY are involved.
//!
//! A Host behind Jump Hosts is reached hop by hop: Komando signs in to the first Jump Host,
//! asks it for a tunnel (`direct-tcpip`) to the next one, runs a new SSH connection inside that
//! tunnel, and so on until the target. Each hop checks its own Host Key and signs in with its
//! own Credential, exactly as if it were opened directly.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};
use anyhow::{Context as _, Result, anyhow};
use futures::channel::oneshot;
use russh::client::{self, AuthResult, Handle};
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::client::KeyboardInteractiveAuthResponse;
use russh::{ChannelMsg, Disconnect, MethodKind, MethodSet, Pty};
use tokio::sync::mpsc;

use super::agent::Agent;
use super::pace::Pace;
use super::sudo::SudoPassword;
use super::{Answer, EventProxy, GridSize, HopStep, InputSink, Prompt, Remembered, SessionEvent, SharedTerm, Status, outdated};
use crate::model::AgentUse;
use crate::policy::Policy;
use crate::vault::Secret;
use zeroize::Zeroizing;

pub enum Command {
    Input(Vec<u8>),
    /// The terminal's answers to what programs asked it, sent like input.
    Replies(super::Replies),
    Resize(GridSize),
    /// Open an SFTP channel on this Session's connection (no second sign-in).
    OpenSftp(oneshot::Sender<Result<crate::sftp::Remote>>),
    /// Open a tunnel on this Session's connection to `port` on the Host itself, for a Remote
    /// Desktop reached through SSH.
    OpenTunnel { port: u16, reply: oneshot::Sender<Result<crate::desktop::Stream>> },
    Close,
    /// End without a word: a new connection is taking this terminal over (Reconnect), so no
    /// "Disconnected" line or status is shown for this one on the way.
    Replace,
}

impl Command {
    /// About to be handled: the answers as input, with any that came since this was sent.
    pub(super) fn now(self) -> Self {
        match self {
            Command::Replies(replies) => Command::Input(super::take_replies(&replies)),
            other => other,
        }
    }
}

/// How the shell loop ends on `Command::Replace`.
const REPLACED: &str = "Replaced by a new connection.";

/// Everything a connection needs, resolved on the UI thread before it starts.
#[derive(Default)]
pub struct Target {
    /// The Hosts to sign in to, in order: Jump Hosts first, the Host with the shell last.
    pub hops: Vec<Hop>,
    /// Komando's own trusted Host Keys.
    pub known_hosts: PathBuf,
    /// Port Forwards opened on the last hop's connection once every hop has signed in.
    pub forwards: Vec<crate::model::PortForward>,
    /// The SSH Agent every hop may sign in with; `None`: no agent.
    pub agent: Option<Agent>,
    /// Which of the agent's keys the Host itself (the last hop) signs in with. Jump Hosts
    /// offer every key, as `ssh -J` does.
    pub host_agent: AgentUse,
    /// Agent Forwarding to the Host itself. Never to its Jump Hosts.
    pub forward_agent: bool,
    /// No shell once signed in (a Files Session): the connection only carries SFTP and
    /// Remote Desktop tunnels, so a server that refuses shells still works.
    pub files_only: bool,
    /// Whether each hop's connection asks for compression (see [`compression_for`]).
    pub compression: crate::model::SshCompression,
    /// An automatic retry after the connection was lost: the lines earlier attempts left in
    /// the output are erased first, so minutes of retrying don't fill it with them.
    pub retry: bool,
    /// What the organization that manages this computer has switched off.
    pub policy: Policy,
}

/// One Host on the way.
pub struct Hop {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: Option<String>,
    /// The saved Credential's secret, if the Vault is unlocked and one is configured.
    pub secret: Option<Secret>,
}

impl Hop {
    /// This hop as `sftp::Endpoint` names it once signed in as `user`.
    fn signed_in_as(&self, user: &str) -> String {
        format!("{user}@{}:{}", self.address, self.port)
    }
}

/// The route a connection along `hops` (the Jump Hosts first) will have signed in along, as
/// `sftp::Endpoint::route` says once it has. Known before connecting only when every hop's user
/// is saved; None when one is asked for.
pub fn route(hops: &[Hop]) -> Option<String> {
    let signed_in_at = hops.iter().map(|hop| Some(hop.signed_in_as(hop.user.as_deref()?))).collect::<Option<Vec<_>>>()?;
    Some(crate::sftp::Endpoint::from_hops(&signed_in_at).route)
}

/// What a connection log line reports, which sets its color.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LogKind {
    Step,
    Good,
    Warn,
    Fail,
}

/// The connection's progress, written into the terminal above where the shell will start:
/// where it is connecting, the Host Key, how it signs in. Once every hop has signed in it is
/// erased, so the shell starts on a clean screen. A connection that fails keeps it, to show
/// why, until an attempt after it signs in: that erases the failed attempts' lines with its own.
#[derive(Clone)]
pub(crate) struct ConnectLog {
    term: SharedTerm,
    proxy: EventProxy,
    /// Lines written since the last `clear`, by this attempt and earlier ones in the terminal.
    lines: Arc<AtomicUsize>,
    /// This attempt's shell opened: its end is told below the shell's output (see `ended`).
    shell_open: Arc<AtomicBool>,
    /// How the last open shell ended, shared by every attempt in this terminal: the attempt
    /// that signs in again writes it, with the time it reconnected, where its log was.
    last_end: Arc<std::sync::Mutex<Option<Ended>>>,
    /// What its lines are tagged with: "SSH", or "Serial" for a Serial Session.
    tag: &'static str,
}

/// How an open shell's connection ended, and when.
pub(crate) struct Ended {
    kind: LogKind,
    reason: String,
    at: chrono::DateTime<chrono::Local>,
}

impl ConnectLog {
    /// A log for `proxy`'s attempt. The terminal remembers its tag, to tag what it says itself.
    pub(crate) fn new(term: SharedTerm, proxy: EventProxy) -> Self {
        *proxy.connect_tag.lock().unwrap() = Some("SSH");
        Self { term, lines: proxy.connect_log.clone(), last_end: proxy.connect_ended.clone(), proxy, shell_open: Arc::default(), tag: "SSH" }
    }

    /// Its lines tagged with `tag` instead of "SSH".
    pub(crate) fn tagged(self, tag: &'static str) -> Self {
        *self.proxy.connect_tag.lock().unwrap() = Some(tag);
        Self { tag, ..self }
    }

    /// The terminal ended the connection itself (Disconnect), so the closed attempt can't say
    /// so: say it as that attempt's log would, tagged the same, then `enter`, how to connect
    /// again. A shell that was open is recorded as ended, so the next sign-in keeps when it was
    /// disconnected and when it reconnected. Returns false in a terminal no backend wrote a log
    /// in (a local shell), which says it itself. `proxy` is the terminal's own.
    pub(crate) fn closed_by_terminal(term: SharedTerm, proxy: EventProxy, kind: LogKind, reason: &str, enter: &str) -> bool {
        let Some(tag) = *proxy.connect_tag.lock().unwrap() else { return false };
        let open = proxy.connect_open.lock().unwrap().is_some();
        let log = Self::new(term, proxy).tagged(tag);
        if open {
            log.ended(kind, reason);
        } else {
            log.line(kind, &if reason.is_empty() { "Disconnected".to_string() } else { format!("Disconnected: {reason}") });
        }
        log.line(LogKind::Step, enter);
        true
    }

    /// The shell opened: from now on the Session is connected.
    pub(crate) fn shell_opened(&self) {
        self.shell_open.store(true, Ordering::Relaxed);
        if self.proxy.is_current() {
            *self.proxy.connect_open.lock().unwrap() = Some(self.tag);
        }
    }

    /// The connection of the shell open in `term` is closed for a new one, as Reconnect does
    /// while it's connected: say it ended, as a drop would, so the output shows where the
    /// reconnect happened then too. `proxy` is the terminal's own: the closed attempt is no
    /// longer heard.
    pub(crate) fn replaced(term: SharedTerm, proxy: EventProxy) {
        let Some(tag) = proxy.connect_open.lock().unwrap().take() else { return };
        Self::new(term, proxy).tagged(tag).ended(LogKind::Step, "Closed to reconnect.");
    }

    pub(crate) fn is_shell_open(&self) -> bool {
        self.shell_open.load(Ordering::Relaxed)
    }

    /// The connection of an open shell ended: say so on a line of its own below the output
    /// (the line after it offers to reconnect), so the last prompt and the cursor no longer look ready for
    /// input. A program that was running can't undo what it switched on any more, so the
    /// terminal leaves an editor's alternate screen and drops mouse reporting and the like;
    /// the next shell starts from plain settings. The lines are part of the log, so the next
    /// attempt erases them once it has signed in, and leaves for good when it disconnected and
    /// reconnected in their place (see `clear`).
    pub(crate) fn ended(&self, kind: LogKind, reason: &str) {
        if !self.proxy.is_current() {
            return;
        }
        *self.last_end.lock().unwrap() = Some(Ended { kind, reason: reason.to_string(), at: chrono::Local::now() });
        self.proxy.connect_open.lock().unwrap().take();
        end_output(&mut *self.term.lock());
        self.line(kind, &format!("Disconnected: {reason}"));
    }

    pub(crate) fn line(&self, kind: LogKind, text: &str) {
        // A closed or replaced attempt writes nothing more into the terminal.
        if !self.proxy.is_current() {
            return;
        }
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *self.term.lock(), note_line(Some(self.tag), kind, text).as_bytes());
        self.lines.fetch_add(1, Ordering::Relaxed);
        self.proxy.send_event(Event::Wakeup);
    }

    /// An automatic retry starts: erase what earlier attempts wrote, as far as it is still on
    /// screen, without the note of how the shell ended, which signing in writes (see `clear`).
    pub(crate) fn erase_earlier(&self) {
        if !self.proxy.is_current() {
            return;
        }
        let erased = Self::erase(&mut self.term.lock(), self.lines.swap(0, Ordering::Relaxed));
        if erased {
            self.proxy.send_event(Event::Wakeup);
        }
    }

    /// Erase the last `lines` lines above the cursor, as far as they are still on screen.
    /// Returns whether anything was erased.
    fn erase<T: EventListener>(term: &mut Term<T>, lines: usize) -> bool {
        let rows = rows_above_cursor(term, lines);
        if rows > 0 {
            // Back to the first log row, then erase from there to the end of the screen.
            let mut parser: Processor = Processor::new();
            parser.advance(term, format!("\r\x1b[{rows}A\x1b[J").as_bytes());
        }
        rows > 0
    }

    /// Signed in: erase the lines written so far, as far as they are still on screen. If an
    /// open shell's connection ended before, say for good when it dropped and when it came
    /// back, so the output shows where the reconnect happened.
    pub(crate) fn clear(&self) {
        if !self.proxy.is_current() {
            return;
        }
        let lines = self.lines.swap(0, Ordering::Relaxed);
        let mut term = self.term.lock();
        let erased = Self::erase(&mut term, lines);
        let mut parser: Processor = Processor::new();
        let ended = self.last_end.lock().unwrap().take();
        if let Some(Ended { kind, reason, at }) = &ended {
            // Not counted as log lines, so no later sign-in erases them.
            let when = at.format("%H:%M:%S");
            parser.advance(&mut *term, note_line(Some(self.tag), *kind, &format!("Disconnected at {when}: {reason}")).as_bytes());
            let now = chrono::Local::now().format("%H:%M:%S");
            parser.advance(&mut *term, note_line(Some(self.tag), LogKind::Good, &format!("Reconnected at {now}")).as_bytes());
        }
        drop(term);
        if erased || ended.is_some() {
            self.proxy.send_event(Event::Wakeup);
        }
    }
}

/// Leave `term` as a new one starts, its text aside: the program or shell that printed in it is
/// gone and can't undo what it switched on any more. Leaves the alternate screen, and starts a
/// new line if the output ended in the middle of one.
pub(crate) fn end_output<T: EventListener>(term: &mut Term<T>) {
    let mut parser: Processor = Processor::new();
    if term.mode().contains(TermMode::ALT_SCREEN) {
        parser.advance(term, b"\x1b[?1049l");
    }
    // Plain text, no open link, ASCII letters.
    parser.advance(term, b"\x1b[0m\x1b]8;;\x1b\\\x0f\x1b(B");
    // The whole screen scrolls, lines wrap, nothing is inserted. The first two move the cursor to
    // the top, so it is saved and put back.
    parser.advance(term, b"\x1b7\x1b[?6l\x1b[r\x1b8\x1b[?7h\x1b[4l\x1b[20l");
    // Cursor shown in the usual shape, normal cursor and keypad keys.
    parser.advance(term, b"\x1b[?25h\x1b[0 q\x1b[?1l\x1b>");
    // No reports of the mouse or of focus, no bracketed paste; the wheel scrolls full-screen programs.
    parser.advance(term, b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?1007h");
    if term.grid().cursor.point.column.0 > 0 {
        parser.advance(term, b"\r\n");
    }
}

/// How many screen rows the last `lines` lines above the cursor take up. A line too long for
/// the terminal wraps onto more than one row; the count stops at the top of the screen, as
/// rows that have scrolled into the Scrollback can't be erased.
fn rows_above_cursor<T>(term: &Term<T>, lines: usize) -> usize {
    let grid = term.grid();
    let mut left = lines;
    let mut rows = 0;
    let mut line = grid.cursor.point.line.0 - 1;
    while left > 0 && line >= 0 {
        rows += 1;
        let continues = line > 0 && grid[Line(line - 1)][grid.last_column()].flags.contains(Flags::WRAPLINE);
        if !continues {
            left -= 1;
        }
        line -= 1;
    }
    rows
}

/// One log line as terminal output: a muted "SSH" tag, a marker colored by `kind`, and the
/// text. Plain ANSI colors, so it follows the terminal theme.
#[cfg(test)]
fn log_line(kind: LogKind, text: &str) -> String {
    note_line(Some("SSH"), kind, text)
}

/// A line of Komando's own in a terminal's output, like a connection log line, tagged with
/// `tag` when given.
pub(crate) fn note_line(tag: Option<&str>, kind: LogKind, text: &str) -> String {
    let (color, mark) = match kind {
        LogKind::Step => ("2", "·"),
        LogKind::Good => ("32", "✓"),
        LogKind::Warn => ("33", "!"),
        LogKind::Fail => ("31", "✕"),
    };
    // Control characters from a server or a Host's name must not drive the terminal.
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let tag = tag.map(|tag| format!("\x1b[90m{tag}\x1b[0m ")).unwrap_or_default();
    format!("\x1b[0m{tag}\x1b[{color}m{mark}\x1b[0m {text}\x1b[0m\r\n")
}

/// The error when the user closes a sign-in question (user name, password, key passphrase).
const CANCELED: &str = super::SIGN_IN_CANCELED;


/// `name (address:port)`, or just `address:port` when the name is the address.
fn describe(hop: &Hop) -> String {
    let at = format!("{}:{}", hop.address, hop.port);
    if hop.name.is_empty() || hop.name == hop.address { at } else { format!("{} ({at})", hop.name) }
}

/// How long reaching one hop may take, Host Key questions aside.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long signing in to one hop may keep waiting on the server, time spent on the user's
/// answers (a password, a code, an SSH agent's approval) aside. Longer than
/// [`CONNECT_TIMEOUT`]: servers pause after a wrong password, and some look users up slowly.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(30);

/// How long ending a connection may take before it is dropped anyway.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// When reaching a hop started counting towards [`CONNECT_TIMEOUT`]: `None` while a Host Key
/// question waits for the user, who may take longer than that to compare a fingerprint. A VNC
/// Remote Desktop's handshake uses it the same way around its sign-in prompt.
#[derive(Clone)]
// tokio's Instant, which is std's except under a test runtime with paused time: there the
// tests below run on a clock no slow machine can make late.
pub(crate) struct ConnectClock(Arc<std::sync::Mutex<Option<tokio::time::Instant>>>);

impl ConnectClock {
    pub(crate) fn new() -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(tokio::time::Instant::now()))))
    }

    fn set(&self, started: Option<tokio::time::Instant>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = started;
    }

    fn started(&self) -> Option<tokio::time::Instant> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stop counting until [`Self::resume`]: a question is on screen.
    pub(crate) fn pause(&self) {
        self.set(None);
    }

    /// Count again from now, with the whole timeout ahead.
    pub(crate) fn resume(&self) {
        self.set(Some(tokio::time::Instant::now()));
    }

    /// `future`, with the clock stopped while it runs: it waits on the user.
    pub(crate) async fn paused<T>(&self, future: impl Future<Output = T>) -> T {
        self.pause();
        let out = future.await;
        self.resume();
        out
    }

    /// `future`'s output, or `None` once it took longer than [`CONNECT_TIMEOUT`] while not
    /// paused.
    pub(crate) async fn limit<T>(&self, timeout: Duration, future: impl Future<Output = T>) -> Option<T> {
        self.resume();
        let mut future = std::pin::pin!(future);
        loop {
            // While paused, look again after a whole timeout: answering resumes the clock,
            // and the next wait then ends when its timeout does.
            let wake = self.started().map_or(tokio::time::Instant::now() + timeout, |started| started + timeout);
            tokio::select! {
                out = &mut future => return Some(out),
                _ = tokio::time::sleep_until(wake) => {
                    if self.started().is_some_and(|started| started.elapsed() >= timeout) {
                        return None;
                    }
                }
            }
        }
    }
}

/// How much of the server's output the operating system may hold for Komando: as much as the
/// SSH window of a direct connection lets the server send ahead ([`WINDOW`], and the most the
/// shell's paced window grows to there; see `pace`).
///
/// With Windows' default receive buffer, output floods stalled: a server writing faster than the
/// buffer drained waited about one timer tick (15 ms) every couple of hundred kilobytes. Against
/// an asyncssh server on the same machine, 1,000,000 log lines took 3.5 s with the default and
/// 1.1 s with this buffer, with no stalls left.
const RECEIVE_BUFFER: u32 = 8 * 1024 * 1024;

/// For benchmarks that compare with how Komando used to connect: every channel at this fixed
/// SSH window, no pacing, and the receive buffer set (`true`) or left to the operating system.
/// Only `tests/throughput.rs` sets it; the app leaves it `None`.
#[doc(hidden)]
pub static FIXED_WINDOW: std::sync::Mutex<Option<(u32, bool)>> = std::sync::Mutex::new(None);

/// How much a server may send on a channel before Komando acknowledges it: the SSH window.
/// russh tops a channel's window up only once half of it is used, so about half of it is on
/// its way per round trip: this caps a Session's output at about 80 MB/s at a round trip of
/// [`WINDOW_ROUND_TRIP`]. The default 2 MiB capped an SFTP download at 40 MB/s at 50 ms before
/// anything else did. `RECEIVE_BUFFER` matches it.
const WINDOW: u32 = 8 * 1024 * 1024;
/// The round trip [`WINDOW`] is meant for.
const WINDOW_ROUND_TRIP: Duration = Duration::from_millis(50);
/// The largest window: for the Jump Hosts' connections, and for a Host far away behind them.
///
/// A Jump Host's connection only carries the tunnel to the next hop, whose own window already
/// limits what is on its way, so a large one holds nothing more back; a smaller one would
/// throttle the connection inside.
const MAX_WINDOW: u32 = 32 * 1024 * 1024;

/// The window for a Host behind Jump Hosts whose round trip from here is `round_trip`: one
/// [`WINDOW`] for every whole [`WINDOW_ROUND_TRIP`], up to [`MAX_WINDOW`].
///
/// Every hop adds its own way there and back, and russh can't grow a window once connected: at
/// a fixed 8 MiB, a Host 25 ms beyond a Jump Host that is 25 ms away printed half as fast as the
/// Jump Host itself would. In whole steps, a Host next to its Jump Host keeps the usual window:
/// a larger one only holds more output on its way, which Ctrl+C then has to wait for.
fn window_for(round_trip: Duration) -> u32 {
    let steps = (round_trip.as_millis() / WINDOW_ROUND_TRIP.as_millis()).clamp(1, (MAX_WINDOW / WINDOW) as u128);
    WINDOW * steps as u32
}

/// What one hop's connection offers the server beyond the usual.
#[derive(Default)]
struct Offer {
    /// Ask for a host certificate ahead of a plain key: only when a trusted authority covers the
    /// host, since a certificate from anyone else would be refused (see `host_cert`).
    certificates: bool,
    /// The user allowed algorithms no longer considered safe for this server (see `outdated`).
    outdated: bool,
    /// Types of Host Key to ask for ahead of the others.
    known_keys: Vec<Algorithm>,
}

/// The client settings for one hop's connection, with a window of `window` bytes: what its SFTP
/// channels and, on a Jump Host's connection, the tunnel onward get. The shell's channel has a
/// paced window of its own instead (see `shell`). `compression` is what the hop offers to
/// compress with, best first (see [`compression_for`]).
fn client_config(
    window: u32,
    offer: &Offer,
    files_only: bool,
    compression: &'static [russh::compression::Name],
) -> Arc<client::Config> {
    let window = FIXED_WINDOW.lock().unwrap().map_or(window, |(window, _)| window);
    let (keepalive_interval, keepalive_max) = keepalive(files_only);
    Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(keepalive_interval),
        keepalive_max,
        window_size: window,
        // russh defaults to 100 queued channel messages (~3.2 MiB at 32 KiB packets), which caps
        // Komando's 8 MiB SSH window on high-bandwidth links and causes unnecessary backpressure.
        channel_buffer_size: 256,
        preferred: russh::Preferred {
            kex: outdated::kex(offer.outdated).into(),
            cipher: outdated::ciphers(offer.outdated).into(),
            mac: outdated::macs(offer.outdated).into(),
            key: outdated::host_keys(offer.outdated, &offer.known_keys).into(),
            host_key_certificates: if offer.certificates { outdated::host_keys(offer.outdated, &[]).into() } else { (&[]).into() },
            compression: std::borrow::Cow::Borrowed(compression),
        },
        ..Default::default()
    })
}

/// How often a hop is asked whether it is still there while it sends nothing, and how many
/// questions may go unanswered before its connection counts as lost.
///
/// russh asks once nothing at all has arrived for an interval, and any packet from the server
/// (output, an answer, a latency ping's reply) starts the count again. The connection is
/// dropped when the next interval runs out with `max` questions unanswered: after
/// `interval × (max + 1)` of silence.
///
/// A shell's link is given up after 45 s of silence (two questions 15 s apart unanswered for
/// another 15 s): a link that is dead becomes a disconnect, and so a reconnect (see
/// `super::Lost`), in under a minute, where 30 s and four questions took two and a half. A
/// slow link that is alive still answers well within that: the server replies to each
/// question at once, and TCP retransmits a lost packet within seconds, so only a stall of
/// over half a minute in both directions ends it. 15 s also keeps a NAT or firewall on the way
/// from forgetting an idle connection, as most do after 30 s at the earliest.
///
/// A Files Session can be silent for a long time between listings, and nobody watches its
/// connection the way a shell's is watched: it gives up after 80 s (20 s × 3).
fn keepalive(files_only: bool) -> (Duration, usize) {
    if files_only { (Duration::from_secs(20), 3) } else { (Duration::from_secs(15), 2) }
}

/// The round trip from which [`SshCompression::Auto`](crate::model::SshCompression) compresses
/// a hop's traffic.
const COMPRESS_FROM: Duration = Duration::from_millis(30);

/// What a hop offers to compress with, best first, for the `mode` chosen in Settings and
/// `setup`, the time the hop took to answer before its key exchange: the TCP handshake of a
/// direct hop, or the tunnel's opening through the Jump Host before it. Both take a round
/// trip to the hop.
///
/// The server takes the first method of this list it knows, so a list that starts with
/// `none` never compresses (unless the server knows nothing else), and one that starts with
/// zlib compresses wherever the server can. `zlib@openssh.com` waits until signed in, so
/// nothing an attacker sends before then reaches the decompressor; servers that don't offer it
/// may still offer plain `zlib`.
///
/// Off and Auto on a near link don't compress: on a LAN, zlib's own speed would cap output that
/// otherwise arrives at hundreds of MB/s (OpenSSH compresses at zlib's default level, some tens
/// of MB/s on one core). From 30 ms away,
/// output is held back by the round trip rather than by the CPU, and text compresses to a
/// third or less, so it arrives sooner and costs less on a metered link.
pub(crate) fn compression_for(mode: crate::model::SshCompression, setup: Duration) -> &'static [russh::compression::Name] {
    use crate::model::SshCompression;
    use russh::compression::{NONE, ZLIB_LEGACY};
    // Never offer pre-auth `zlib` (`ZLIB`): `ZLIB_LEGACY` (`zlib@openssh.com`) starts only after
    // authentication, and `Off` offers only `none`.
    const PLAIN: &[russh::compression::Name] = &[NONE];
    const COMPRESSED: &[russh::compression::Name] = &[ZLIB_LEGACY, NONE];
    match mode {
        SshCompression::Off => PLAIN,
        SshCompression::On => COMPRESSED,
        SshCompression::Auto if setup >= COMPRESS_FROM => COMPRESSED,
        SshCompression::Auto => PLAIN,
    }
}

/// How long a hop's connection may go without any write making progress before it counts as
/// lost: the same silence limit as [`keepalive`]. `russh` flushes writes outside its select
/// loop, where `inactivity_timeout: None` would otherwise let a blackholed socket stall for
/// the operating system's TCP retransmission timeout (up to 15 minutes on Linux).
fn write_stall_limit(files_only: bool) -> Duration {
    let (interval, max) = keepalive(files_only);
    interval * (max as u32 + 1)
}

/// Bounds a write or flush that makes no progress for `limit` (a blackholed socket whose send
/// buffer filled up). On the normal path where writes succeed at once, no timer is created.
struct WriteTimeout<S> {
    inner: S,
    limit: Duration,
    timer: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
    /// Until the connection is made: dropped at the other end, nobody waits for it any more.
    connecting: Option<oneshot::Receiver<()>>,
}

impl<S> WriteTimeout<S> {
    fn new(inner: S, limit: Duration) -> Self {
        Self { inner, limit, timer: None, connecting: None }
    }

    fn check_stall<T>(&mut self, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<T>> {
        let timer = self.timer.get_or_insert_with(|| Box::pin(tokio::time::sleep(self.limit)));
        if timer.as_mut().poll(cx).is_ready() {
            self.timer = None;
            std::task::Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "write stalled")))
        } else {
            std::task::Poll::Pending
        }
    }
}

/// Exchange keys with the server at the other end of `stream`. russh does that on a task of its
/// own, which waits for the server for as long as the connection lasts: given up (timed out or
/// canceled) before the keys are exchanged, this closes the connection too.
async fn exchange_keys<H, S>(config: Arc<client::Config>, mut stream: WriteTimeout<S>, handler: H) -> Result<Handle<H>, H::Error>
where
    H: client::Handler + Send + 'static,
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (connected, connecting) = oneshot::channel();
    stream.connecting = Some(connecting);
    let handle = client::connect_stream(config, stream, handler).await?;
    let _ = connected.send(());
    Ok(handle)
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for WriteTimeout<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Some(connecting) = &mut self.connecting {
            match std::pin::Pin::new(connecting).poll(cx) {
                std::task::Poll::Ready(Ok(())) => self.connecting = None,
                std::task::Poll::Ready(Err(oneshot::Canceled)) => {
                    return std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionAborted.into()));
                }
                std::task::Poll::Pending => {}
            }
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for WriteTimeout<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match std::pin::Pin::new(&mut self.inner).poll_write(cx, buf) {
            std::task::Poll::Ready(result) => {
                self.timer = None;
                std::task::Poll::Ready(result)
            }
            std::task::Poll::Pending => self.check_stall(cx),
        }
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match std::pin::Pin::new(&mut self.inner).poll_flush(cx) {
            std::task::Poll::Ready(result) => {
                self.timer = None;
                std::task::Poll::Ready(result)
            }
            std::task::Poll::Pending => self.check_stall(cx),
        }
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// How long Happy Eyeballs (RFC 8305) gives one address before starting the next in parallel,
/// so a blackholed IPv6 or unreachable secondary address doesn't burn the whole connect timeout.
const HAPPY_EYEBALLS_DELAY: Duration = Duration::from_millis(250);

/// Interleave address families (RFC 8305 §4), keeping the resolver's first family first and
/// each family's own order intact, so a broken IPv6 route falls back to IPv4 on the second try.
fn interleave_addrs(addrs: Vec<std::net::SocketAddr>) -> Vec<std::net::SocketAddr> {
    let Some(first) = addrs.first() else {
        return addrs;
    };
    let first_v6 = first.is_ipv6();
    let (mut primary, mut secondary): (std::collections::VecDeque<_>, std::collections::VecDeque<_>) =
        addrs.into_iter().partition(|a| a.is_ipv6() == first_v6);
    if secondary.is_empty() {
        return primary.into();
    }
    let mut out = Vec::with_capacity(primary.len() + secondary.len());
    while !primary.is_empty() || !secondary.is_empty() {
        if let Some(addr) = primary.pop_front() {
            out.push(addr);
        }
        if let Some(addr) = secondary.pop_front() {
            out.push(addr);
        }
    }
    out
}

async fn connect_one(addr: std::net::SocketAddr, set_buffer: bool) -> std::io::Result<(tokio::net::TcpStream, Duration)> {
    let socket = if addr.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
    // A smaller buffer only costs speed, so a refusal is not an error.
    if set_buffer && let Err(err) = socket.set_recv_buffer_size(RECEIVE_BUFFER) {
        log::warn!("setting the TCP receive buffer: {err}");
    }
    let started = Instant::now();
    let stream = socket.connect(addr).await?;
    let handshake = started.elapsed();
    // Keystrokes go out at once rather than waiting to be batched.
    stream.set_nodelay(true)?;
    Ok((stream, handshake))
}

/// Connect to the first address in `addrs` that answers, racing successive addresses after
/// `delay` (or immediately when an earlier attempt fails), as RFC 8305 specifies.
async fn connect_addrs(
    addrs: Vec<std::net::SocketAddr>,
    delay: Duration,
    address: &str,
) -> std::io::Result<(tokio::net::TcpStream, Duration)> {
    use futures::StreamExt as _;
    let addrs = interleave_addrs(addrs);
    let set_buffer = FIXED_WINDOW.lock().unwrap().is_none_or(|(_, set_buffer)| set_buffer);
    if addrs.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{address} has no address")));
    }
    if addrs.len() == 1 {
        return connect_one(addrs[0], set_buffer).await;
    }
    let mut remaining = addrs.into_iter();
    let mut pending = futures::stream::FuturesUnordered::new();
    let mut last_error = None;
    let first = remaining.next().expect("non-empty");
    pending.push(connect_one(first, set_buffer));
    let mut next_attempt = remaining.len() > 0;
    let mut stagger = tokio::time::Instant::now() + delay;
    loop {
        if next_attempt {
            tokio::select! {
                biased;
                res = pending.next(), if !pending.is_empty() => match res {
                    Some(Ok(connected)) => return Ok(connected),
                    Some(Err(err)) => {
                        last_error = Some(err);
                        // Fast failure (e.g. ConnectionRefused, NetworkUnreachable): start the
                        // next address at once rather than waiting out the stagger delay.
                        if let Some(addr) = remaining.next() {
                            pending.push(connect_one(addr, set_buffer));
                            next_attempt = remaining.len() > 0;
                            stagger = tokio::time::Instant::now() + delay;
                        } else {
                            next_attempt = false;
                        }
                    }
                    None => {}
                },
                _ = tokio::time::sleep_until(stagger) => {
                    if let Some(addr) = remaining.next() {
                        pending.push(connect_one(addr, set_buffer));
                        next_attempt = remaining.len() > 0;
                        stagger = tokio::time::Instant::now() + delay;
                    } else {
                        next_attempt = false;
                    }
                }
            }
        } else {
            match pending.next().await {
                Some(Ok(connected)) => return Ok(connected),
                Some(Err(err)) => last_error = Some(err),
                None => break,
            }
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("{address} has no address"))))
}

/// A TCP connection to `address:port`, racing resolved addresses with Happy Eyeballs (RFC 8305),
/// with a receive buffer of [`RECEIVE_BUFFER`].
pub(crate) async fn open_tcp(address: &str, port: u16) -> std::io::Result<tokio::net::TcpStream> {
    open_tcp_timed(address, port).await.map(|(stream, _)| stream)
}

/// [`open_tcp`], with how long the handshake of the address that answered took: about a round
/// trip to it. Looking the name up isn't counted.
pub(crate) async fn open_tcp_timed(address: &str, port: u16) -> std::io::Result<(tokio::net::TcpStream, Duration)> {
    let addrs: Vec<_> = tokio::net::lookup_host((address, port)).await?.collect();
    connect_addrs(addrs, HAPPY_EYEBALLS_DELAY, address).await
}

/// Threads for SSH and SFTP: one per CPU but one, which is left for the UI, between 2 and 8.
///
/// Output is parsed on these threads, so they bound how much output all Sessions together take
/// in, and how soon a key typed in one Session shows while others print. With 8 Sessions each
/// printing 500,000 log lines, 2 threads took 2.3 s in all and delayed a typed key by up to 24 ms;
/// 8 threads took 0.95 s and at most 2.4 ms.
fn ssh_threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1)).clamp(2, 8)
}

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(ssh_threads())
            .thread_name("komando-ssh")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

pub fn spawn(target: Target, size: GridSize, term: SharedTerm, proxy: EventProxy) -> InputSink {
    let (tx, rx) = mpsc::unbounded_channel();
    let sink = InputSink::Ssh(tx);
    proxy.set_responder(sink.clone());
    runtime().spawn(async move {
        proxy.send(SessionEvent::Status(Status::Connecting));
        let log = ConnectLog::new(term.clone(), proxy.clone());
        let (reason, kind, lost) = match run(target, size, term, proxy.clone(), log.clone(), rx).await {
            // The new connection says what happens from here.
            Ok(reason) if reason == REPLACED => return,
            Ok(reason) => (reason, LogKind::Step, false),
            Err(err) => {
                let reason = format!("{err:#}");
                if !log.is_shell_open() {
                    // Closing a sign-in question is the user's choice, not a failure.
                    let canceled = reason.ends_with(super::SIGN_IN_CANCELED);
                    log.line(if canceled { LogKind::Step } else { LogKind::Fail }, &reason);
                }
                (reason, LogKind::Fail, super::is_lost(&err))
            }
        };
        // Enter reconnects a disconnected Session: say so where the user is looking.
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

pub(crate) struct Client {
    host: String,
    port: u16,
    /// The Certificate Authorities trusted for this host (see `host_cert`): a host certificate
    /// signed by one of them is trusted without asking.
    authorities: Vec<PublicKey>,
    /// Keys an `@revoked` line in a known_hosts file lists: never trusted, not even if the
    /// user is asked and says yes.
    revoked: Arc<Vec<PublicKey>>,
    known_hosts: PathBuf,
    proxy: EventProxy,
    log: ConnectLog,
    /// Which hop this connection is, for progress events.
    hop: usize,
    /// Paused while the Host Key question waits for an answer.
    clock: ConnectClock,
    /// A policy keeps the user from trusting another key once one is trusted.
    keep_host_keys: bool,
    /// The Remote forwards this connection asked the server for. Empty on Jump Hosts.
    remote_forwards: super::forward::RemoteForwards,
    /// Room for forwarded agent channels: each opens a connection to the agent here.
    agent_channels: Arc<tokio::sync::Semaphore>,
    /// Agent Forwarding is on for this connection: the agent its channels go to. Only ever
    /// the Host's own connection.
    forward_agent: Option<Agent>,
    /// The connection's key exchange, for the agent to know which server forwarded requests
    /// come through. Set once connected.
    binding: Arc<OnceLock<russh::keys::agent::AgentSessionBinding>>,
    /// Why a connection on the way went away, said by the first hop that noticed: the shell's
    /// channel only sees that it ended.
    dropped: Dropped,
}

/// Why a Session's connection went away, once one of its hops has said so.
pub(crate) type Dropped = Arc<std::sync::Mutex<Option<String>>>;

/// How the end of a hop's connection reads in the output.
fn drop_reason(reason: &client::DisconnectReason<anyhow::Error>) -> String {
    match reason {
        client::DisconnectReason::ReceivedDisconnect(info) if info.message.trim().is_empty() => {
            "The server ended the connection.".to_string()
        }
        client::DisconnectReason::ReceivedDisconnect(info) => format!("The server ended the connection: {}", info.message.trim()),
        client::DisconnectReason::Error(err) => match err.downcast_ref::<russh::Error>() {
            Some(russh::Error::KeepaliveTimeout | russh::Error::InactivityTimeout) => "The server stopped answering.".to_string(),
            Some(russh::Error::HUP) => "The server closed the connection.".to_string(),
            Some(russh::Error::IO(err)) if err.kind() == std::io::ErrorKind::TimedOut => {
                "The server stopped answering.".to_string()
            }
            Some(russh::Error::IO(err)) => format!("The connection dropped: {err}"),
            _ => "The connection dropped.".to_string(),
        },
    }
}

impl client::Handler for Client {
    type Error = anyhow::Error;

    /// The connection ended without Komando ending it: noted for the shell, which only sees its
    /// channel end.
    async fn disconnected(&mut self, reason: client::DisconnectReason<Self::Error>) -> Result<(), Self::Error> {
        let why = drop_reason(&reason);
        log::info!("connection to {}:{} ended: {why}", self.host, self.port);
        self.dropped.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(why);
        match reason {
            client::DisconnectReason::ReceivedDisconnect(_) => Ok(()),
            client::DisconnectReason::Error(err) => Err(err),
        }
    }

    /// The server opens a channel to the SSH Agent (Agent Forwarding): carried to the agent
    /// here when forwarding is on for this Host, refused otherwise.
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let Some(agent) = self.forward_agent.clone() else {
            reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        };
        match self.agent_channels.clone().try_acquire_owned() {
            Ok(slot) => {
                reply.accept().await;
                let binding = self.binding.get().cloned();
                tokio::spawn(async move {
                    agent.relay(channel, binding).await;
                    drop(slot);
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ResourceShortage).await,
        }
        Ok(())
    }

    /// A connection to a Remote forward's port on the server: carried to its address here.
    /// One for a port Komando didn't ask for is refused.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if self.remote_forwards.accept(connected_port, Box::new(channel.into_stream())) {
            reply.accept().await;
        } else {
            reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        }
        Ok(())
    }

    // Channels a server has no reason to open: Komando never asks for X11 or socket forwarding,
    // and serves no sessions or connections itself. russh accepts these unless told otherwise.

    async fn server_channel_open_session(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        Ok(())
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _socket_path: &str,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _socket_path: &str,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        Ok(())
    }

    async fn check_server_key(&mut self, server_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        // Before any question: its answer would be saved under this address.
        refuse_unusable_address(&self.host)?;
        let key: &PublicKey = match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            PublicKeyOrCertificate::Certificate(cert) => return self.check_certificate(cert),
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        self.proxy.send(SessionEvent::Hop { index: self.hop, step: HopStep::CheckingKey });
        self.log.line(LogKind::Step, &format!("Host key {} {fingerprint}", key.algorithm()));
        refuse_revoked(&self.revoked, key.key_data(), &self.host, "host key").inspect_err(|_| {
            self.log.line(LogKind::Fail, "Host key is revoked in known_hosts");
        })?;

        // Komando's own list first, then the user's OpenSSH known_hosts (read-only import).
        let mut sources = vec![self.known_hosts.clone()];
        if let Some(home) = dirs::home_dir() {
            sources.push(home.join(".ssh").join("known_hosts"));
        }
        for path in &sources {
            if !path.exists() {
                continue;
            }
            // Komando's own list, unreadable, would make every Host look new: its key would be
            // asked about as on a first connection, though one may be trusted there already.
            let own = path == &self.known_hosts;
            let readable = std::fs::File::open(path).map(drop);
            match readable.map_err(russh::keys::Error::from).and_then(|()| russh::keys::check_known_hosts_path(&self.host, self.port, key, path)) {
                Ok(true) => {
                    self.log.line(LogKind::Good, "Host key matches the trusted one");
                    if path != &self.known_hosts {
                        let _ = learn_known_host(&self.host, self.port, key, &self.known_hosts);
                    }
                    return Ok(true);
                }
                Ok(false) => {}
                Err(russh::keys::Error::KeyChanged { .. }) if self.keep_host_keys => {
                    self.log.line(LogKind::Fail, "Host key changed since you trusted it");
                    return Err(self.host_key_kept("has changed"));
                }
                Err(russh::keys::Error::KeyChanged { .. }) => {
                    self.log.line(LogKind::Fail, "Host key changed since you trusted it: waiting for you to decide");
                    let previous = russh::keys::known_hosts::known_host_keys_path(&self.host, self.port, path)
                        .ok()
                        .and_then(|keys| keys.into_iter().find(|(_, old)| old.algorithm() == key.algorithm()))
                        .map(|(_, old)| old.fingerprint(HashAlg::Sha256).to_string());
                    let (reply, answer) = oneshot::channel();
                    self.proxy.send(SessionEvent::Prompt(Prompt::HostKeyChanged {
                        fingerprint,
                        previous,
                        algorithm: key.algorithm().to_string(),
                        openssh: path != &self.known_hosts,
                        reply,
                    }));
                    self.clock.pause();
                    let trusted = answer.await.unwrap_or(false);
                    self.clock.resume();
                    if !trusted {
                        return Err(anyhow!(
                            "The host key of {} has changed. Connection blocked: this can mean someone is intercepting the connection.",
                            self.host
                        ));
                    }
                    replace_known_host(&self.host, self.port, key, &self.known_hosts)?;
                    self.log.line(LogKind::Warn, "Old host key replaced: the new one is trusted from now on");
                    return Ok(true);
                }
                Err(err) if own => {
                    self.log.line(LogKind::Fail, &format!("Komando's known_hosts couldn't be read: {err}"));
                    return Err(anyhow!(
                        "Komando's list of trusted host keys couldn't be read ({err}), so the key of {} can't be checked. Fix or remove {} and connect again.",
                        self.host,
                        path.display()
                    ));
                }
                Err(err) => log::warn!("reading {}: {err}", path.display()),
            }
        }

        // Keys of other types already trusted for this host: russh reports those as unknown
        // rather than changed, but the user should not be told this is a first connection.
        let mut other_types: Vec<String> = sources
            .iter()
            .filter_map(|path| russh::keys::known_hosts::known_host_keys_path(&self.host, self.port, path).ok())
            .flatten()
            .map(|(_, known)| known.algorithm().to_string())
            .filter(|algorithm| *algorithm != key.algorithm().to_string())
            .collect();
        other_types.sort();
        other_types.dedup();
        let expected_cert = !self.authorities.is_empty();
        // Another way to stand in for a server with a trusted key: present one of a type that
        // isn't trusted yet, or a plain key in place of its certificate.
        if self.keep_host_keys && (expected_cert || !other_types.is_empty()) {
            self.log.line(LogKind::Fail, "This host presented a key that isn't the trusted one");
            return Err(self.host_key_kept("isn't the one trusted for it"));
        }
        if expected_cert {
            self.log.line(LogKind::Warn, "A certificate authority is trusted for this host, yet it presented an unsigned host key: waiting for you to decide");
        } else if other_types.is_empty() {
            self.log.line(LogKind::Warn, "First connection to this host: waiting for you to trust its key");
        } else {
            self.log.line(LogKind::Warn, "This host presented a key of a type not trusted before: waiting for you to decide");
        }
        let (reply, answer) = oneshot::channel();
        self.proxy.send(SessionEvent::Prompt(Prompt::HostKey {
            fingerprint,
            algorithm: key.algorithm().to_string(),
            other_types,
            expected_cert,
            reply,
        }));
        self.clock.pause();
        let trusted = answer.await.unwrap_or(false);
        self.clock.resume();
        if trusted {
            learn_known_host(&self.host, self.port, key, &self.known_hosts)?;
            self.log.line(LogKind::Good, "Host key trusted");
            Ok(true)
        } else {
            Err(anyhow!("Host key not trusted."))
        }
    }
}

/// Add `key` for `host:port` to Komando's known_hosts at `path`, which only the user may read
/// on Linux and macOS: it lists every Host the user connects to.
fn learn_known_host(host: &str, port: u16, key: &PublicKey, path: &std::path::Path) -> Result<()> {
    let _writer = KNOWN_HOSTS_WRITER.lock().unwrap_or_else(|e| e.into_inner());
    learn_known_host_locked(host, port, key, path)
}

/// Several Sessions can trust keys at the same time: each read, rewrite and append of
/// Komando's known_hosts happens whole, or one could put back a key another just replaced.
static KNOWN_HOSTS_WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Forwarded agent connections at a time: the server decides how many it opens. Room for a tool
/// that signs in to many servers at once from there.
const MAX_AGENT_CHANNELS: usize = 128;

/// Refuse an address that `known_hosts` would read as other than this one host.
fn refuse_unusable_address(host: &str) -> Result<()> {
    if crate::text::names_one_host(host) {
        return Ok(());
    }
    Err(anyhow!("\"{}\" isn't a usable host name. Correct the address in Edit host and connect again.", server_text(host, 100)))
}

fn learn_known_host_locked(host: &str, port: u16, key: &PublicKey, path: &std::path::Path) -> Result<()> {
    refuse_unusable_address(host)?;
    if let Some(dir) = path.parent() {
        crate::model::create_private_dir(dir)?;
    }
    // Made private first: russh would create it readable by others.
    drop(crate::model::open_private_append(path).with_context(|| format!("Opening {}", path.display()))?);
    russh::keys::known_hosts::learn_known_hosts_path(host, port, key, path)?;
    Ok(())
}

/// Trust `key` as the only key of `host:port` in Komando's known_hosts at `path`: every entry
/// for that host is removed (as `ssh-keygen -R` does) and the new key added. Komando's list is
/// checked before the user's OpenSSH known_hosts, so a key that changed there is replaced too,
/// without touching that file.
fn replace_known_host(host: &str, port: u16, key: &PublicKey, path: &std::path::Path) -> Result<()> {
    refuse_unusable_address(host)?;
    let host_port = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
    let _writer = KNOWN_HOSTS_WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let existing = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(err).with_context(|| format!("Reading {}", path.display())),
    };
    let not_this_host = format!("!{host_port}");
    // Bytes, so a comment that isn't UTF-8 is kept as it is.
    let mut kept = Vec::with_capacity(existing.len());
    for line in existing.split_inclusive(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('@') {
            kept.extend_from_slice(line);
            kept.push(b'\n');
            continue;
        }
        let split_at = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        let hosts = &trimmed[..split_at];
        let rest = &trimmed[split_at..];
        let mut remaining: Vec<&str> = hosts
            .split(',')
            .filter(|entry| !russh::keys::known_hosts::match_known_host_entry(host, port, entry))
            .collect();
        // A pattern (`*.example.com`) still takes the host in: rule it out, and the key stays
        // trusted for the others.
        let pattern = super::host_cert::host_matches(&host_port, &remaining.join(","));
        if pattern {
            remaining.push(&not_this_host);
        }
        if !pattern && remaining.len() == hosts.split(',').count() {
            // Line did not match this host: keep it byte-for-byte.
            kept.extend_from_slice(line);
            kept.push(b'\n');
        } else if !remaining.is_empty() {
            // Preserve sibling hostnames sharing this known_hosts line.
            kept.extend_from_slice(remaining.join(",").as_bytes());
            kept.extend_from_slice(rest.as_bytes());
            kept.push(b'\n');
        }
    }
    // The old key out and the new one in, in one write: stopped halfway, the host would look
    // new on the next connection and its first-connection question would be asked again.
    kept.extend_from_slice(format!("{host_port} {}\n", key.to_openssh()?).as_bytes());
    if let Some(dir) = path.parent() {
        crate::model::create_private_dir(dir)?;
    }
    crate::model::write_atomic(path, &kept)?;
    // An entry this could not recognize would still hold the old key.
    match russh::keys::known_hosts::known_host_keys_path(host, port, path) {
        Ok(known) if !known.is_empty() && known.iter().all(|(_, known)| known.key_data() == key.key_data()) => Ok(()),
        _ => Err(anyhow!(
            "Couldn't replace the old host key of {host}: remove its line from {} and connect again.",
            path.display()
        )),
    }
}

/// Komando's known_hosts and then the user's OpenSSH one.
fn known_hosts_files(own: &std::path::Path) -> Vec<PathBuf> {
    let mut files = vec![own.to_path_buf()];
    if let Some(home) = dirs::home_dir() {
        files.push(home.join(".ssh").join("known_hosts"));
    }
    files
}

/// The `@cert-authority` lines (without any that are also `@revoked`) and `@revoked` keys of
/// Komando's known_hosts and the user's OpenSSH one, reading each file once.
///
/// Komando's own has to be readable: a key revoked there must not be trusted because of that.
/// The user's is only a source to import from, which another program may keep to itself, so the
/// connection goes on without it, and the log says so.
fn known_authorities_and_revoked(
    own: &std::path::Path,
    log: &ConnectLog,
) -> Result<(Vec<super::host_cert::Authority>, Vec<PublicKey>)> {
    let mut authorities = Vec::new();
    let mut revoked = Vec::new();
    for path in known_hosts_files(own) {
        let (file_authorities, file_revoked) = match super::host_cert::read_both(&path) {
            Ok(read) => read,
            Err(err) if path == own => {
                log.line(LogKind::Fail, &format!("Komando's known_hosts couldn't be read: {err}"));
                return Err(anyhow!(
                    "Komando's list of trusted host keys couldn't be read ({err}), so no host's key can be checked. Fix or remove {} and connect again.",
                    path.display()
                ));
            }
            Err(err) => {
                log.line(LogKind::Warn, &format!("{} couldn't be read, so keys trusted or revoked there don't count: {err}", path.display()));
                continue;
            }
        };
        authorities.extend(file_authorities);
        revoked.extend(file_revoked);
    }
    authorities.retain(|authority| !super::host_cert::is_revoked(&revoked, authority.key.key_data()));
    Ok((authorities, revoked))
}

/// An error when `key` is revoked: the connection stops without asking, as OpenSSH does.
fn refuse_revoked(revoked: &[PublicKey], key: &russh::keys::ssh_key::public::KeyData, host: &str, what: &str) -> Result<()> {
    if super::host_cert::is_revoked(revoked, key) {
        return Err(anyhow!(
            "The {what} of {host} is marked @revoked in known_hosts. Connection blocked: it must not be trusted again."
        ));
    }
    Ok(())
}

impl Client {
    /// The error when a policy keeps the user from trusting another key for this host.
    fn host_key_kept(&self, what: &str) -> anyhow::Error {
        anyhow!(
            "The host key of {} {what}. Connection blocked: your organization doesn't allow trusting a new one here. Ask your administrator to check the server.",
            self.host
        )
    }

    /// A host certificate: trusted when one of the host's authorities signed it for this host
    /// and it is in date. Otherwise the connection stops; there is no key to fall back on that
    /// the user could compare.
    fn check_certificate(&self, cert: &russh::keys::Certificate) -> Result<bool> {
        self.proxy.send(SessionEvent::Hop { index: self.hop, step: HopStep::CheckingKey });
        self.log.line(LogKind::Step, &format!("Host certificate {} (key ID \"{}\")", cert.algorithm(), cert.key_id()));
        refuse_revoked(&self.revoked, cert.public_key(), &self.host, "host certificate's key")
            .and_then(|()| refuse_revoked(&self.revoked, cert.signature_key(), &self.host, "host certificate's authority"))
            .inspect_err(|_| self.log.line(LogKind::Fail, "Host certificate refused: a key it rests on is revoked in known_hosts"))?;
        let authorities: Vec<&PublicKey> = self.authorities.iter().collect();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
        match super::host_cert::check(cert, &self.host, &authorities, now) {
            Ok(authority) => {
                self.log.line(LogKind::Good, &format!("Host certificate signed by the trusted authority {authority}"));
                Ok(true)
            }
            Err(why) => {
                self.log.line(LogKind::Fail, &format!("Host certificate refused: {why}"));
                Err(anyhow!(
                    "{} presented a host certificate that can't be trusted: {why}. Its authority is trusted by an @cert-authority line in known_hosts.",
                    self.host
                ))
            }
        }
    }
}

/// The types of the keys trusted for `hop` in Komando's known_hosts and the user's OpenSSH one.
fn known_key_types(known_hosts: &std::path::Path, hop: &Hop) -> Vec<Algorithm> {
    known_hosts_files(known_hosts)
        .iter()
        .filter_map(|path| russh::keys::known_hosts::known_host_keys_path(&hop.address, hop.port, path).ok())
        .flatten()
        .map(|(_, key)| key.algorithm())
        .collect()
}

/// `hop` has none of the algorithms Komando offers, only outdated ones: go on with them if the
/// user says so, now and from then on. An error when they don't, or a policy rules it out.
async fn allow_outdated(
    policy: &Policy,
    allowed: &std::path::Path,
    hop: &Hop,
    algorithms: Vec<String>,
    proxy: &EventProxy,
    log: &ConnectLog,
) -> Result<()> {
    let offered = algorithms.join(", ");
    if policy.disable_outdated_ssh {
        log.line(LogKind::Fail, &format!("The server only supports outdated encryption: {offered}"));
        return Err(anyhow!(
            "{} only supports outdated encryption ({offered}), which your organization doesn't allow.",
            hop.address
        ));
    }
    log.line(LogKind::Warn, &format!("The server only supports outdated encryption ({offered}): waiting for you to decide"));
    let (reply, answer) = oneshot::channel();
    proxy.send(SessionEvent::Prompt(Prompt::Outdated { algorithms, reply }));
    if !answer.await.unwrap_or(false) {
        return Err(anyhow!("{} only supports outdated encryption ({offered}), which you didn't allow.", hop.address));
    }
    // Still good for this connection: the next one asks again.
    if let Err(err) = outdated::allow(allowed, &hop.address, hop.port) {
        log::warn!("Couldn't remember that outdated encryption is allowed for {}: {err}", hop.address);
    }
    log.line(LogKind::Warn, "Connecting again with outdated encryption");
    Ok(())
}

/// The algorithm to sign in with for an RSA key: the best the server says it takes. Servers
/// that don't say, or take nothing better, get SHA-1, unless a policy rules that out.
async fn rsa_hash(handle: &Handle<Client>, policy: &Policy) -> Result<Option<HashAlg>> {
    let hash = handle.best_supported_rsa_hash().await?.flatten();
    Ok(hash.or(policy.disable_outdated_ssh.then_some(HashAlg::Sha512)))
}

/// Ask the user, with `clock` stopped until they answer.
async fn ask(
    proxy: &EventProxy,
    clock: &ConnectClock,
    label: &str,
    secret: bool,
    remember: Option<bool>,
    error: Option<String>,
) -> Option<Answer> {
    let (reply, answer) = oneshot::channel();
    proxy.send(SessionEvent::Prompt(Prompt::Input { label: label.into(), secret, remember, error, reply }));
    clock.paused(answer).await.ok().flatten()
}

async fn run(
    target: Target,
    mut size: GridSize,
    term: SharedTerm,
    proxy: EventProxy,
    log: ConnectLog,
    mut commands: mpsc::UnboundedReceiver<Command>,
) -> Result<String> {
    let (authorities, revoked) = known_authorities_and_revoked(&target.known_hosts, &log)?;
    let revoked = Arc::new(revoked);
    let remote_forwards = super::forward::RemoteForwards::default();
    let dropped = Dropped::default();
    if target.retry {
        log.erase_earlier();
    }
    let connecting = async {
        // Every hop's connection stays open: the next one runs through it.
        let mut handles: Vec<Handle<Client>> = Vec::with_capacity(target.hops.len());
        // The last hop's user and the password it signed in with, offered at sudo prompts.
        let mut sudo = None;
        // The Host's connection window: the most its shell's paced window grows to.
        let mut host_window = WINDOW;
        // "user@address:port" of each hop signed in to: where SFTP channels on it lead.
        let mut signed_in_at: Vec<String> = Vec::with_capacity(target.hops.len());
        for (index, hop) in target.hops.iter().enumerate() {
            proxy.send(SessionEvent::Hop { index, step: HopStep::Reaching });
            match index {
                0 => log.line(LogKind::Step, &format!("Connecting to {}", describe(hop))),
                _ => log.line(LogKind::Step, &format!("Opening a tunnel to {} through {}", describe(hop), target.hops[index - 1].name)),
            }
            let clock = ConnectClock::new();
            let is_host = index + 1 == target.hops.len();
            let binding = Arc::new(OnceLock::new());
            let host_authorities: Vec<PublicKey> =
                super::host_cert::for_host(&authorities, &hop.address, hop.port).into_iter().cloned().collect();
            let handler = || Client {
                host: hop.address.clone(),
                port: hop.port,
                authorities: host_authorities.clone(),
                revoked: revoked.clone(),
                known_hosts: target.known_hosts.clone(),
                proxy: proxy.clone(),
                log: log.clone(),
                hop: index,
                clock: clock.clone(),
                keep_host_keys: target.policy.disable_changed_host_keys,
                remote_forwards: if is_host { remote_forwards.clone() } else { Default::default() },
                forward_agent: if is_host && target.forward_agent { target.agent.clone() } else { None },
                agent_channels: Arc::new(tokio::sync::Semaphore::new(MAX_AGENT_CHANNELS)),
                binding: binding.clone(),
                dropped: dropped.clone(),
            };
            let timed_out = || anyhow::Error::new(super::Lost(format!("{}{}:{}", super::TIMED_OUT, hop.address, hop.port)));
            let is_jump = index + 1 < target.hops.len();
            // Reach the hop and exchange keys with it, over its own network connection or a tunnel
            // through the hop before. Returns the window its connection got too.
            let reach = async |offer: Offer| -> Result<(Handle<Client>, u32)> {
                let Some(through) = handles.last() else {
                    return clock
                        .limit(CONNECT_TIMEOUT, async {
                            let (stream, handshake) = open_tcp_timed(&hop.address, hop.port).await?;
                            // Bound stalled writes on blackholed links.
                            let stream = WriteTimeout::new(stream, write_stall_limit(target.files_only));
                            let window = if is_jump { MAX_WINDOW } else { WINDOW };
                            let compression = compression_for(target.compression, handshake);
                            log::debug!("connected to {} in {handshake:?}: compression {:?}", describe(hop), compression.first());
                            let config = client_config(window, &offer, target.files_only, compression);
                            Ok((exchange_keys(config, stream, handler()).await?, window))
                        })
                        .await
                        .ok_or_else(timed_out)?;
                };
                let via = &target.hops[index - 1].name;
                let opening = std::time::Instant::now();
                let tunnel = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    through.channel_open_direct_tcpip(hop.address.as_str(), hop.port as u32, "127.0.0.1", 0),
                )
                .await
                .map_err(|_| timed_out())?
                .map_err(|err| {
                    let lost = super::transport_lost(&err);
                    let why = format!("{via} couldn't open a tunnel to {}:{}: {err}", hop.address, hop.port);
                    // The Host behind it is down or out of reach, as when it restarts.
                    if lost { anyhow::Error::new(super::Lost(why)) } else { anyhow!(why) }
                })?;
                // The Jump Host answers once its own connection onwards is up: about a round
                // trip from here to this hop.
                let round_trip = opening.elapsed();
                let window = if is_jump { MAX_WINDOW } else { window_for(round_trip) };
                let compression = compression_for(target.compression, round_trip);
                log::debug!(
                    "tunnel to {} opened in {round_trip:?}: window {} KiB, compression {:?}",
                    describe(hop),
                    window / 1024,
                    compression.first()
                );
                let config = client_config(window, &offer, target.files_only, compression);
                let stream = WriteTimeout::new(tunnel.into_stream(), write_stall_limit(target.files_only));
                let connecting = exchange_keys(config, stream, handler());
                let handle = clock.limit(CONNECT_TIMEOUT, connecting).await.ok_or_else(timed_out)??;
                Ok((handle, window))
            };
            // Only where a changed key can't be accepted: a server that got another type of key
            // since must be recognized by the one trusted.
            let known_keys = match target.policy.disable_changed_host_keys {
                true => known_key_types(&target.known_hosts, hop),
                false => vec![],
            };
            let certificates = !host_authorities.is_empty();
            let offer = |outdated| Offer { certificates, outdated, known_keys: known_keys.clone() };
            let allowed_outdated = outdated::beside(&target.known_hosts);
            let allowed = !target.policy.disable_outdated_ssh && outdated::is_allowed(&allowed_outdated, &hop.address, hop.port);
            let (mut handle, window) = match reach(offer(allowed)).await {
                Err(err) if !allowed && let Some(algorithms) = outdated::only_offers(&err) => {
                    allow_outdated(&target.policy, &allowed_outdated, hop, algorithms, &proxy, &log).await?;
                    proxy.send(SessionEvent::Hop { index, step: HopStep::Reaching });
                    reach(offer(true)).await?
                }
                reached => reached?,
            };
            host_window = window;
            if let Some(context) = handle.agent_session_binding() {
                let _ = binding.set(context.clone());
            }
            let (user, remember_user) = match hop.user.clone() {
                Some(user) => (user, false),
                None => {
                    log.line(LogKind::Step, "No user name saved for this host: waiting for one");
                    let answer = ask(&proxy, &clock, &format!("User name for {}", hop.name), false, Some(false), None)
                        .await
                        .ok_or_else(|| anyhow!(CANCELED))?;
                    (answer.value.to_string(), answer.remember)
                }
            };
            proxy.send(SessionEvent::Hop { index, step: HopStep::SigningIn });
            // Saved only once it signed in, so a mistyped user name is not remembered. Before the
            // password, so the password's vault entry is labeled with it.
            let agent_use = if is_host { target.host_agent.clone() } else { AgentUse::Any };
            let agent = target.agent.as_ref().filter(|_| agent_use != AgentUse::Off);
            let signed_in = clock
                .limit(
                    SIGN_IN_TIMEOUT,
                    authenticate(
                        &mut handle, &user, &hop.address, hop.secret.as_ref(), agent, &agent_use, &target.policy, &proxy, &log, &clock,
                    ),
                )
                .await
                .ok_or_else(|| super::Lost(format!("{}{}:{}", super::TIMED_OUT_SIGNING_IN, hop.address, hop.port)))?
                .map_err(|err| match err.downcast_ref::<russh::Error>() {
                    // It hung up instead of answering: restarting, or tired of wrong passwords.
                    Some(russh::Error::RecvError | russh::Error::SendError) => hung_up(&hop.address),
                    _ => err,
                })?;
            log.line(LogKind::Good, &format!("Signed in to {} as {user}", hop.name));
            signed_in_at.push(hop.signed_in_as(&user));
            let at = super::SignedInAt { address: hop.address.clone(), port: hop.port };
            if remember_user {
                proxy.send(SessionEvent::Remember { hop: index, at: at.clone(), what: Remembered::User(user.clone()) });
            }
            if let Some(password) = &signed_in.password
                && signed_in.remember
            {
                proxy.send(SessionEvent::Remember { hop: index, at: at.clone(), what: Remembered::Password(password.clone()) });
            }
            sudo = signed_in.password.map(|password| SudoPassword::new(user, &hop.address, password));
            proxy.send(SessionEvent::Hop { index, step: HopStep::Done });
            handles.push(handle);
        }
        anyhow::Ok((handles, sudo, host_window, signed_in_at))
    };
    // What is asked for meanwhile waits for the shell, but closed or replaced, signing in stops
    // where it is: the user may have canceled it to keep a password from being sent.
    let mut queued = std::collections::VecDeque::new();
    let ends = |c: &Command| matches!(c, Command::Close | Command::Replace);
    let (handles, sudo, host_window, signed_in_at) =
        match super::unless_ended(connecting, &mut commands, &mut queued, ends).await {
            Ok(connected) => connected?,
            Err(Some(Command::Replace)) => return Ok(REPLACED.to_string()),
            Err(_) => return Ok(super::CLOSED_BY_USER.to_string()),
        };
    // Signed in everywhere: the shell starts where the log began. Without one, the log stays:
    // it is what a Files Session shows while it isn't browsing.
    if !target.files_only {
        log.clear();
    }
    let endpoint = crate::sftp::Endpoint::from_hops(&signed_in_at);
    // Shared with SFTP channels opened on the same connection.
    let handles: Vec<_> = handles.into_iter().map(Arc::new).collect();
    let handle = handles.last().ok_or_else(|| anyhow!("Nothing to connect to."))?;
    // Scoped to this Session: dropping the set aborts even a ping that never answers. Each
    // hop's round trip includes the Jump Hosts before it, all the way from this computer.
    let mut monitors = tokio::task::JoinSet::new();
    for (index, (hop, handle)) in target.hops.iter().zip(&handles).enumerate() {
        let handle = handle.clone();
        let proxy = proxy.clone();
        let active = proxy.window_activity();
        monitors.spawn(super::latency::monitor(index, hop.name.clone(), active, move || {
            let handle = handle.clone();
            async move {
                // russh's helper also returns Ok when its reply channel is dropped on
                // disconnect. A closed connection must never become a successful sample.
                handle.send_ping().await.is_ok() && !handle.is_closed()
            }
        }, move |latency| proxy.send(SessionEvent::Latency(latency))));
    }
    if !proxy.is_current() {
        return Ok(REPLACED.to_string());
    }
    let result = if !target.files_only {
        // Dropped with the Session, which closes every listener and connection.
        let forwards = start_forwards(handle, &target.forwards, &remote_forwards, &proxy);
        if target.forward_agent && target.agent.is_none() {
            log::info!("agent forwarding is on, but there is no SSH agent to forward");
        }
        let forward_agent = target.forward_agent && target.agent.is_some();
        let host = target.hops.last().map(|hop| format!("{}:{}", hop.address, hop.port)).unwrap_or_default();
        let result =
            shell(handle, &endpoint, &host, &mut size, &term, &proxy, &log, &mut commands, queued, sudo, host_window, forward_agent, &dropped).await;
        drop(forwards);
        result
    } else {
        without_shell(handle, &endpoint, &proxy, &mut commands, queued, &dropped).await
    };
    monitors.shutdown().await;
    // Always end the connection with the terminal, so SFTP channels opened on it end too.
    // A server that stopped answering doesn't hold the tab: the connections drop with `handles`.
    let _ = tokio::time::timeout(DISCONNECT_TIMEOUT, async {
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        // The Jump Hosts' connections, innermost first.
        for jump in handles[..handles.len() - 1].iter().rev() {
            let _ = jump.disconnect(Disconnect::ByApplication, "", "en").await;
        }
    })
    .await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn shell(
    handle: &Arc<Handle<Client>>,
    endpoint: &crate::sftp::Endpoint,
    host: &str,
    size: &mut GridSize,
    term: &SharedTerm,
    proxy: &EventProxy,
    log: &ConnectLog,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    // Commands to handle next, in order: asked for while connecting, or while typing was held up.
    mut queued: std::collections::VecDeque<Command>,
    mut sudo: Option<SudoPassword>,
    max_window: u32,
    forward_agent: bool,
    dropped: &Dropped,
) -> Result<String> {
    // The shell's window follows the link (see `pace`), so output doesn't pile up in a queue
    // that still scrolls past after Ctrl+C. Opening the channel with it keeps the server from
    // sending the connection's large window's worth first.
    let mut pace = Pace::up_to(max_window);
    let paced = FIXED_WINDOW.lock().unwrap().is_none();
    // The requests below don't wait for replies; opening the channel does.
    let opening = async {
        if paced { handle.channel_open_session_with_window(pace.window()).await } else { handle.channel_open_session().await }
    };
    let channel = tokio::time::timeout(CONNECT_TIMEOUT, opening)
        .await
        .map_err(|_| super::Lost(format!("{}{host}", super::TIMED_OUT_OPENING_SHELL)))??;
    let window = paced.then(|| set_window(handle, channel.id(), paced_window(&pace)));
    // Signing in took a while: the pane has been laid out since the connection started, so
    // open the shell at its size rather than resize it straight after (a shell that starts at
    // one size and is resized at once can leave blank lines behind).
    if let Some(latest) = proxy.size() {
        *size = latest;
    }
    channel
        .request_pty(
            false,
            "xterm-256color",
            size.cols as u32,
            size.rows as u32,
            size.pixel_width(),
            size.pixel_height(),
            TERMINAL_MODES,
        )
        .await?;
    // Most servers only accept LANG and LC_* (sshd's AcceptEnv); the rest are dropped
    // silently, so asking costs nothing.
    channel.set_env(false, "COLORTERM", "truecolor").await?;
    if forward_agent {
        // Without a reply, as OpenSSH's client asks: a server that doesn't allow it just never
        // opens an agent channel.
        channel.agent_forward(false).await?;
    }
    channel.request_shell(true).await?;
    log.shell_opened();
    proxy.send(SessionEvent::Status(Status::Connected));

    let (mut read_half, write_half) = channel.split();
    let write_half = Arc::new(write_half);
    type WriteFut = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), russh::Error>> + Send>>;
    // An in-flight write runs alongside `read_half.wait()` so a full remote channel window
    // never blocks `Close`/EOF, stdout draining, or tab close/replace commands.
    let mut pending_write: Option<(WriteFut, bool)> = None;

    let mut output = Output::default();
    // Output that arrived in several messages, parsed in one go (see `BATCH`) without copying
    // every message into a flat buffer, and the message that ended it, handled next.
    let mut msgs = Vec::new();
    let mut held: Option<ChannelMsg> = None;
    // Coalesces rapid window/divider drag resizes so slow links don't drown in SIGWINCH redraws.
    let mut resizer = ResizeCoalescer::new(*size);
    // Until the server prints something: blank lines before it are dropped.
    let mut at_start = true;
    let mut exit_status = None;
    // Reusable task for pacing pings so floods don't spawn a task and oneshot per ping.
    let mut pinger = paced.then(|| Pinger::new(handle));
    if let Some(pinger) = &mut pinger
        && pace.started(Instant::now())
        && !pinger.send()
    {
        pace.answered(false, Instant::now());
    }
    let reason = loop {
        let sync_deadline = output.sync_deadline();
        let resize_deadline = resizer.deadline();
        let waiting_ping = pinger.as_ref().is_some_and(Pinger::is_in_flight);
        let write_in_flight = pending_write.is_some();
        tokio::select! {
            msg = async { match held.take() { Some(msg) => Some(msg), None => read_half.wait().await } } => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    // Output that is already waiting is parsed with this message, under shared
                    // lock stretches and with one Wakeup, without copying into a flat buffer.
                    // Signed in with a password too: the sudo prompt is looked for at the end
                    // of what was shown, which a batch ends with as well.
                    msgs.clear();
                    let mut total = data.len();
                    while total < BATCH {
                        match read_half.try_wait() {
                            Some(ChannelMsg::Data { data: more }) | Some(ChannelMsg::ExtendedData { data: more, .. }) => {
                                total += more.len();
                                msgs.push(more);
                            }
                            other => {
                                held = other;
                                break;
                            }
                        }
                    }
                    if let Some(pinger) = &mut pinger {
                        let now = Instant::now();
                        if pace.output(total, now) && !pinger.send() {
                            pace.answered(false, now);
                        }
                    }
                    if msgs.is_empty() {
                        let bytes = skip_leading_blank_lines(&mut at_start, &data);
                        match &mut sudo {
                            Some(sudo) => show_watching_sudo(&mut output, term, proxy, sudo, bytes),
                            None => output.feed(term, proxy, bytes),
                        }
                    } else {
                        let mut slices: smallvec::SmallVec<[&[u8]; 16]> = smallvec::SmallVec::with_capacity(msgs.len() + 1);
                        let first = skip_leading_blank_lines(&mut at_start, &data);
                        if !first.is_empty() {
                            slices.push(first);
                        }
                        for more in &msgs {
                            let bytes = skip_leading_blank_lines(&mut at_start, more);
                            if !bytes.is_empty() {
                                slices.push(bytes);
                            }
                        }
                        match &mut sudo {
                            Some(sudo) => show_watching_sudo_slices(&mut output, term, proxy, sudo, &slices),
                            None => output.feed_slices(term, proxy, &slices),
                        }
                        drop(slices);
                        msgs.clear();
                        if msgs.capacity() > 64 {
                            msgs.shrink_to(16);
                        }
                    }
                }
                // The shell is the only request that asks for a reply: refused, nothing runs.
                Some(ChannelMsg::Failure) => {
                    output.flush(term, proxy);
                    break "The server refused to start a shell.".to_string();
                }
                Some(ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
                // The exit status may still follow the end of output; wait for Close.
                Some(ChannelMsg::Eof) => {}
                Some(ChannelMsg::Close) => {
                    output.flush(term, proxy);
                    break match exit_status {
                        Some(0) | None => "Connection closed.".to_string(),
                        Some(code) => format!("Remote shell exited with code {code}."),
                    };
                }
                // The channel ended without the server closing it: the connection went away.
                None => {
                    output.flush(term, proxy);
                    let why = dropped.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    return Err(super::Lost(why.unwrap_or_else(|| "The connection dropped.".to_string())).into());
                }
                Some(_) => {}
            },
            done = async { pending_write.as_mut().expect("a write").0.as_mut().await }, if write_in_flight => {
                let (_, was_input) = pending_write.take().expect("a write");
                match done {
                    // The connection is gone. Reading goes on: it has the output that came before,
                    // and says how the shell or the connection ended.
                    Ok(()) | Err(russh::Error::SendError) => {}
                    Err(err) => return Err(err.into()),
                }
                // After the key, so the ping doesn't hold it up.
                if was_input
                    && let Some(pinger) = &mut pinger
                {
                    let now = Instant::now();
                    if pace.typed(now) && !pinger.send() {
                        pace.answered(false, now);
                    }
                }
            }
            command = async {
                if !write_in_flight {
                    match queued.pop_front() {
                        Some(command) => Some(command),
                        None => commands.recv().await,
                    }
                } else {
                    commands.recv().await
                }
            } => match command.map(|command| if write_in_flight { command } else { command.now() }) {
                Some(Command::OpenSftp(reply)) => {
                    let (handle, endpoint) = (handle.clone(), endpoint.clone());
                    tokio::spawn(async move {
                        let _ = reply.send(crate::sftp::Remote::open(handle, endpoint).await);
                    });
                }
                Some(Command::OpenTunnel { port, reply }) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(open_tunnel(&handle, port).await);
                    });
                }
                Some(Command::Close) | None => break super::CLOSED_BY_USER.to_string(),
                Some(Command::Replace) => break REPLACED.to_string(),
                Some(other) if write_in_flight => queued.push_back(other),
                // Taken as input above.
                Some(Command::Replies(_)) => {}
                Some(Command::Input(mut bytes)) => {
                    // Flush any coalesced resize first so the shell sees the latest size before typing.
                    let apply = resizer.flush(Instant::now());
                    if let Some(apply) = apply {
                        *size = apply;
                    }
                    let ends = |c: &Command| matches!(c, Command::Close | Command::Replace);
                    match &mut sudo {
                        Some(sudo) => {
                            let typed = sudo.typed(bytes);
                            if typed.clear {
                                output.feed(term, proxy, super::sudo::CLEAR);
                            }
                            if let Some(pos) = queued.iter().position(ends) {
                                break match queued.remove(pos) {
                                    Some(Command::Replace) => REPLACED.to_string(),
                                    _ => super::CLOSED_BY_USER.to_string(),
                                };
                            }
                            let send = typed.send;
                            let w = write_half.clone();
                            pending_write = Some((
                                Box::pin(async move {
                                    if let Some(apply) = apply {
                                        w.window_change(
                                            apply.cols as u32,
                                            apply.rows as u32,
                                            apply.pixel_width(),
                                            apply.pixel_height(),
                                        )
                                        .await?;
                                    }
                                    w.data(&send[..]).await
                                }),
                                true,
                            ));
                        }
                        None => {
                            drain_queued_input(&mut bytes, &mut queued, commands);
                            if let Some(pos) = queued.iter().position(ends) {
                                break match queued.remove(pos) {
                                    Some(Command::Replace) => REPLACED.to_string(),
                                    _ => super::CLOSED_BY_USER.to_string(),
                                };
                            }
                            let w = write_half.clone();
                            pending_write = Some((
                                Box::pin(async move {
                                    if let Some(apply) = apply {
                                        w.window_change(
                                            apply.cols as u32,
                                            apply.rows as u32,
                                            apply.pixel_width(),
                                            apply.pixel_height(),
                                        )
                                        .await?;
                                    }
                                    w.data_bytes(bytes).await
                                }),
                                true,
                            ));
                        }
                    }
                }
                Some(Command::Resize(mut new_size)) => {
                    drain_queued_resizes(&mut new_size, &mut queued, commands);
                    if let Some(pos) = queued.iter().position(|c| matches!(c, Command::Close | Command::Replace)) {
                        break match queued.remove(pos) {
                            Some(Command::Replace) => REPLACED.to_string(),
                            _ => super::CLOSED_BY_USER.to_string(),
                        };
                    }
                    if let Some(apply) = resizer.request(new_size, Instant::now()) {
                        *size = apply;
                        let w = write_half.clone();
                        pending_write = Some((
                            Box::pin(async move {
                                w.window_change(
                                    apply.cols as u32,
                                    apply.rows as u32,
                                    apply.pixel_width(),
                                    apply.pixel_height(),
                                )
                                .await
                            }),
                            false,
                        ));
                    }
                }
            },
            // A program began a synchronized update (DECSET 2026) and did not finish it in
            // time: show what it drew so far rather than freezing the screen.
            _ = sleep_until(sync_deadline), if sync_deadline.is_some() => output.flush(term, proxy),
            _ = sleep_until(resize_deadline), if !write_in_flight && resize_deadline.is_some() => {
                if let Some(apply) = resizer.take_due(Instant::now()) {
                    *size = apply;
                    let w = write_half.clone();
                    pending_write = Some((
                        Box::pin(async move {
                            w.window_change(
                                apply.cols as u32,
                                apply.rows as u32,
                                apply.pixel_width(),
                                apply.pixel_height(),
                            )
                            .await
                        }),
                        false,
                    ));
                }
            }
            answer = async { pinger.as_mut().expect("a pinger").recv().await }, if waiting_ping => {
                pace.answered(answer, Instant::now());
                if let Some(window) = &window {
                    let wanted = paced_window(&pace);
                    window.send_if_modified(|current| std::mem::replace(current, wanted) != wanted);
                }
            }
        }
    };
    Ok(reason)
}

/// A connection without a shell (a Files Session): it serves SFTP channels and tunnels until
/// it is closed or the server goes away.
async fn without_shell(
    handle: &Arc<Handle<Client>>,
    endpoint: &crate::sftp::Endpoint,
    proxy: &EventProxy,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    mut queued: std::collections::VecDeque<Command>,
    dropped: &Dropped,
) -> Result<String> {
    proxy.send(SessionEvent::Status(Status::Connected));
    // Nothing reads from the connection here, so check now and then that it is still up.
    let mut check = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            command = async { match queued.pop_front() { Some(command) => Some(command), None => commands.recv().await } } => match command {
                Some(Command::OpenSftp(reply)) => {
                    let (handle, endpoint) = (handle.clone(), endpoint.clone());
                    tokio::spawn(async move {
                        let _ = reply.send(crate::sftp::Remote::open(handle, endpoint).await);
                    });
                }
                Some(Command::OpenTunnel { port, reply }) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(open_tunnel(&handle, port).await);
                    });
                }
                // No shell to type into or to size.
                Some(Command::Input(_) | Command::Replies(_) | Command::Resize(_)) => {}
                Some(Command::Close) | None => return Ok(super::CLOSED_BY_USER.to_string()),
                Some(Command::Replace) => return Ok(REPLACED.to_string()),
            },
            _ = check.tick() => {
                if handle.is_closed() {
                    let why = dropped.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    return Ok(why.unwrap_or_else(|| "Connection closed.".to_string()));
                }
            }
        }
    }
}

/// Start the Session's Port Forwards on the Host's connection (see `forward`).
fn start_forwards(
    handle: &Arc<Handle<Client>>,
    forwards: &[crate::model::PortForward],
    remote: &super::forward::RemoteForwards,
    proxy: &EventProxy,
) -> super::forward::RunningForwards {
    use super::forward::{BoxTunnel, Listen, OpenError, Opener};
    let open: Opener = {
        let handle = handle.clone();
        Arc::new(move |host: String, port: u16, from: std::net::SocketAddr| {
            let handle = handle.clone();
            Box::pin(async move {
                match handle.channel_open_direct_tcpip(host, u32::from(port), from.ip().to_string(), u32::from(from.port())).await {
                    Ok(channel) => Ok(Box::new(channel.into_stream()) as BoxTunnel),
                    Err(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::AdministrativelyProhibited)) => {
                        Err(OpenError::Prohibited)
                    }
                    Err(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)) => Err(OpenError::Unreachable),
                    Err(err) => Err(OpenError::Other(err.to_string())),
                }
            })
        })
    };
    let listen: Listen = {
        let handle = handle.clone();
        Arc::new(move |address: String, port: u32| {
            let handle = handle.clone();
            Box::pin(async move {
                match handle.tcpip_forward(address, port).await {
                    Ok(_) => Ok(()),
                    Err(russh::Error::RequestDenied) => Err(super::forward::remote_refused(port as u16)),
                    Err(err) => Err(format!("Couldn't ask the server to listen on port {port}: {err}")),
                }
            })
        })
    };
    let proxy = proxy.clone();
    super::forward::start(forwards, open, listen, remote, Arc::new(move |status| proxy.send(SessionEvent::Forward(status))))
}

/// A tunnel to `port` on the Host itself, over the Session's connection. The channel is
/// copied to one end of an in-memory pipe, whose other end is returned: the desktop engines
/// want a stream they may share between threads, which a channel is not.
async fn open_tunnel(handle: &Arc<Handle<Client>>, port: u16) -> Result<crate::desktop::Stream> {
    let channel = handle
        .channel_open_direct_tcpip("localhost", u32::from(port), "127.0.0.1", 0)
        .await
        .with_context(|| format!("The SSH server refused a tunnel to port {port} on this host"))?;
    let (near, mut far) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        let mut channel = channel.into_stream();
        // Match two full SSH packets (32 KiB each) instead of tokio's 8 KiB default.
        let _ = tokio::io::copy_bidirectional_with_sizes(&mut channel, &mut far, 64 * 1024, 64 * 1024).await;
    });
    Ok(Box::new(near))
}

/// The shell channel's window as `pace` wants it: its size, and when it is topped up.
fn paced_window(pace: &Pace) -> (u32, russh::TopUp) {
    (pace.window(), if pace.top_up_at_half() { russh::TopUp::Half } else { russh::TopUp::Eighth })
}

/// Keeps the shell channel `id` at the window sent here, from a task of its own: the shell loop
/// must never wait for the connection, which may itself be waiting for the shell loop to take
/// output. Only the latest window is sent. Ends with the sender.
fn set_window(
    handle: &Arc<Handle<Client>>,
    id: russh::ChannelId,
    window: (u32, russh::TopUp),
) -> tokio::sync::watch::Sender<(u32, russh::TopUp)> {
    let (sender, mut latest) = tokio::sync::watch::channel(window);
    let handle = handle.clone();
    tokio::spawn(async move {
        while latest.changed().await.is_ok() {
            let (window, top_up) = *latest.borrow_and_update();
            if handle.set_channel_window(id, window, top_up).await.is_err() {
                return;
            }
        }
    });
    sender
}

/// Sends pacing pings on a single task for the lifetime of a shell: the shell loop never waits
/// for the connection (which may be waiting on the shell loop to drain output), and floods
/// avoid spawning a new task and oneshot channel on every ping.
struct Pinger {
    trigger: mpsc::Sender<()>,
    answered: mpsc::Receiver<bool>,
    in_flight: bool,
}

impl Pinger {
    fn new(handle: &Arc<Handle<Client>>) -> Self {
        let (trigger, mut requests) = mpsc::channel::<()>(1);
        let (reply, answered) = mpsc::channel::<bool>(1);
        let handle = handle.clone();
        tokio::spawn(async move {
            while requests.recv().await.is_some() {
                let ok = handle.send_ping().await.is_ok();
                if reply.send(ok).await.is_err() || !ok {
                    return;
                }
            }
        });
        Self { trigger, answered, in_flight: false }
    }

    /// Ask the task to send one ping. Returns `false` if the task already ended.
    fn send(&mut self) -> bool {
        if self.trigger.try_send(()).is_ok() {
            self.in_flight = true;
            true
        } else {
            false
        }
    }

    fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    async fn recv(&mut self) -> bool {
        let ok = self.answered.recv().await.unwrap_or(false);
        self.in_flight = false;
        ok
    }
}

/// Shows output, and offers the sign-in password after a sudo prompt for the signed-in user:
/// a hint after the prompt, where there is room for it on the line and the screen is the
/// shell's (not a full-screen program's, which would draw over it).
fn show_watching_sudo(output: &mut Output, term: &SharedTerm, proxy: &EventProxy, sudo: &mut SudoPassword, data: &[u8]) {
    if sudo.output_arrives() {
        output.feed(term, proxy, super::sudo::CLEAR);
    }
    output.feed(term, proxy, data);
    if sudo.output_shown(data) {
        offer_sudo_hint(output, term, proxy, sudo);
    }
}

fn show_watching_sudo_slices(output: &mut Output, term: &SharedTerm, proxy: &EventProxy, sudo: &mut SudoPassword, slices: &[&[u8]]) {
    if sudo.output_arrives() {
        output.feed(term, proxy, super::sudo::CLEAR);
    }
    output.feed_slices(term, proxy, slices);
    if sudo.output_shown_slices(slices) {
        offer_sudo_hint(output, term, proxy, sudo);
    }
}

fn offer_sudo_hint(output: &mut Output, term: &SharedTerm, proxy: &EventProxy, sudo: &mut SudoPassword) {
    // Inside a synchronized update neither the prompt nor the hint shows until it ends: a server
    // could ask for a password unseen and have the next Enter answer it.
    if output.sync_deadline().is_some() {
        return;
    }
    let (room, color) = {
        let term = term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        (term.columns().saturating_sub(term.grid().cursor.point.column.0 + 1), sudo_hint_color(&term, proxy))
    };
    if let Some(color) = color
        && let Some(hint) = sudo.offer(room, color)
    {
        output.feed(term, proxy, hint.as_bytes());
    }
}

/// The color (SGR) the sudo hint is drawn in: muted, or the text's where muted can't be read.
/// `None` when neither stands out from the background: programs may change the terminal's colors,
/// and a hint nobody can see mustn't have Enter send a password.
fn sudo_hint_color(term: &Term<EventProxy>, proxy: &EventProxy) -> Option<&'static str> {
    const READABLE: f32 = 2.;
    let reports = proxy.reports.lock().unwrap();
    let Some(palette) = &reports.palette else { return Some("90") };
    let shown = |color| {
        let rgb = palette.resolve(Color::Named(color), term.colors());
        u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b])
    };
    let background = shown(NamedColor::Background);
    [("90", NamedColor::BrightBlack), ("39", NamedColor::Foreground)]
        .into_iter()
        .find(|(_, color)| crate::theme::contrast(shown(*color), background) >= READABLE)
        .map(|(sgr, _)| sgr)
}

/// POSIX terminal modes for the remote PTY, as OpenSSH sends them from a local terminal.
/// Without them the server falls back to kernel defaults, which on Linux leave out IUTF8:
/// then backspace in cooked mode (`read`, `cat`, password prompts) deletes one byte of a
/// multi-byte character instead of the whole character.
const TERMINAL_MODES: &[(Pty, u32)] = &[
    (Pty::VINTR, 0x03),
    (Pty::VQUIT, 0x1c),
    (Pty::VERASE, 0x7f),
    (Pty::VKILL, 0x15),
    (Pty::VEOF, 0x04),
    (Pty::VSUSP, 0x1a),
    (Pty::VWERASE, 0x17),
    (Pty::VLNEXT, 0x16),
    (Pty::ICRNL, 1),
    (Pty::IUTF8, 1),
    (Pty::ISIG, 1),
    (Pty::ICANON, 1),
    (Pty::IEXTEN, 1),
    (Pty::ECHO, 1),
    (Pty::ECHOE, 1),
    (Pty::ECHOK, 1),
    (Pty::ECHOCTL, 1),
    (Pty::ECHOKE, 1),
    (Pty::OPOST, 1),
    (Pty::ONLCR, 1),
    (Pty::CS8, 1),
    (Pty::TTY_OP_ISPEED, 38400),
    (Pty::TTY_OP_OSPEED, 38400),
];

/// How much queued keystroke input is merged into one SSH packet when multiple chunks are
/// already waiting (e.g., key repeat or typing during a momentary link stall).
pub(super) const INPUT_COALESCE_MAX: usize = 32 * 1024;

/// A resize after this much quiet goes to the server immediately (0 ms delay for maximize or
/// toggling the sidebar). Resizes arriving faster than this (dragging a window edge or split
/// divider) are coalesced and flushed once they settle for [`RESIZE_SETTLE`].
const RESIZE_COOLDOWN: Duration = Duration::from_millis(120);
const RESIZE_SETTLE: Duration = Duration::from_millis(80);

/// Throttles rapid terminal resize storms while keeping isolated resizes immediate.
pub(super) struct ResizeCoalescer {
    sent: GridSize,
    last_sent: Option<Instant>,
    pending: Option<(GridSize, Instant)>,
}

impl ResizeCoalescer {
    pub(super) fn new(initial: GridSize) -> Self {
        Self { sent: initial, last_sent: None, pending: None }
    }

    /// Record a new size. Returns `Some(size)` when it should be sent to the server right away.
    pub(super) fn request(&mut self, new_size: GridSize, now: Instant) -> Option<GridSize> {
        if new_size == self.sent {
            self.pending = None;
            return None;
        }
        if self.pending.is_none() && self.last_sent.is_none_or(|at| now.duration_since(at) >= RESIZE_COOLDOWN) {
            self.sent = new_size;
            self.last_sent = Some(now);
            return Some(new_size);
        }
        self.pending = Some((new_size, now + RESIZE_SETTLE));
        None
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, at)| at)
    }

    pub(super) fn take_due(&mut self, now: Instant) -> Option<GridSize> {
        if self.pending.is_some_and(|(_, at)| now >= at) {
            self.flush(now)
        } else {
            None
        }
    }

    pub(super) fn flush(&mut self, now: Instant) -> Option<GridSize> {
        let (new_size, _) = self.pending.take()?;
        if new_size == self.sent {
            return None;
        }
        self.sent = new_size;
        self.last_sent = Some(now);
        Some(new_size)
    }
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
            if matches!(front, Command::Resize(_)) {
                if let Some(Command::Resize(next)) = queued.pop_front() {
                    *latest = next;
                }
                continue;
            }
            break;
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

/// The most output collected when several messages are already waiting. Parsing releases
/// the terminal lock between smaller pieces (see `PARSE_CHUNK`).
const BATCH: usize = 512 * 1024;

/// Bound ordinary parsing's lock hold without giving up network batching. The parser keeps
/// UTF-8, escape sequence and synchronized-update state across pieces.
const PARSE_CHUNK: usize = 128 * 1024;

/// The output with line breaks before the server's first visible output left out, while
/// `at_start`. Network gear (Cisco IOS, for one) starts a session with empty lines before its
/// prompt, which would leave the prompt below a gap at the top of the terminal.
fn skip_leading_blank_lines<'a>(at_start: &mut bool, bytes: &'a [u8]) -> &'a [u8] {
    if !*at_start {
        return bytes;
    }
    let first = bytes.iter().position(|b| !matches!(b, b'\r' | b'\n')).unwrap_or(bytes.len());
    if first < bytes.len() {
        *at_start = false;
    }
    &bytes[first..]
}

async fn sleep_until(deadline: Option<std::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

/// Parses program output into the grid the way alacritty's PTY loop does for Local
/// Sessions, including synchronized updates: while a program draws inside one, the grid is
/// left alone and the UI is not woken, so it never shows a half-drawn screen.
#[derive(Default)]
pub struct Output {
    parser: Processor,
}

impl Output {
    pub fn feed(&mut self, term: &SharedTerm, proxy: &EventProxy, bytes: &[u8]) {
        self.feed_slices(term, proxy, &[bytes]);
    }

    /// Parse `slices` into the grid in order, releasing `term` after every `PARSE_CHUNK` bytes
    /// so the UI never waits long, and waking the UI at most once for the whole batch.
    pub(crate) fn feed_slices(&mut self, term: &SharedTerm, proxy: &EventProxy, slices: &[&[u8]]) {
        let mut wakeup = false;
        let mut guard = None;
        let mut locked = 0usize;
        for &slice in slices {
            let mut rest = slice;
            while !rest.is_empty() {
                let take = rest.len().min(PARSE_CHUNK - locked);
                let (chunk, tail) = rest.split_at(take);
                let term_guard = guard.get_or_insert_with(|| term.lock());
                let sync_before = self.parser.sync_bytes_count();
                self.parser.advance(&mut **term_guard, chunk);
                if self.parser.sync_bytes_count() < sync_before + chunk.len() {
                    wakeup = true;
                }
                locked += take;
                if locked >= PARSE_CHUNK {
                    guard = None;
                    locked = 0;
                }
                rest = tail;
            }
        }
        drop(guard);
        if wakeup {
            proxy.send_event(Event::Wakeup);
        }
        // After the grid has it, so whatever is typed next lands after this output.
        if proxy.is_waiting() {
            for &slice in slices {
                proxy.watch_output(slice);
            }
        }
    }

    /// When a pending synchronized update must be shown even if it never ends.
    pub(crate) fn sync_deadline(&self) -> Option<std::time::Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Apply a pending synchronized update now.
    pub(crate) fn flush(&mut self, term: &SharedTerm, proxy: &EventProxy) {
        if self.parser.sync_bytes_count() > 0 {
            self.parser.stop_sync(&mut *term.lock());
            proxy.send_event(Event::Wakeup);
        }
    }
}

/// How a hop signed in.
struct SignedIn {
    /// The password that worked, saved or typed; `None` for a key.
    password: Option<Zeroizing<String>>,
    /// It was typed with "Remember" ticked: save it for the Host.
    remember: bool,
}

/// Where signing in with a password stands, shared by the password and keyboard-interactive
/// methods and across a server's several steps (a key, then a one-time code, say).
struct PasswordState<'a> {
    /// The saved password, until it has been tried once.
    saved: Option<&'a str>,
    /// The tick on "Remember", carried over from one question to the next.
    remember: bool,
    /// A typed password may be remembered: not after a saved key, which it would replace in
    /// the Vault (or, for a Project's key, override on the Host) when the server asks for both.
    /// Nor where a policy keeps passwords out of the Vault.
    can_remember: bool,
    /// Why the last try failed, shown with the next question.
    last_error: Option<String>,
    /// A rejected saved password ends the method rather than asking for one: the SSH Agent's
    /// keys come before a typed password.
    agent_next: bool,
    signed_in: SignedIn,
    /// Stopped while a question waits for the user.
    clock: ConnectClock,
}

/// What one sign-in method came to.
enum Step {
    /// Signed in.
    Done,
    /// Accepted, but the server asks for more, by one of these methods.
    More(MethodSet),
    /// Turned down; the server still accepts these methods.
    Refused(MethodSet),
}

/// Tries of a method the user typed answers for before Komando gives up, as OpenSSH does.
const TRIES: usize = 3;

/// `address` names the machine in the password question, so a Jump Host's (perhaps from a
/// shared Project) can't pass for another's.
///
/// The order: a saved key, then the SSH Agent's keys (`agent_use` of them), then passwords.
/// A saved password goes before the agent's keys, though: a server counts every key offered
/// as a failed try, and an agent with many keys would use them up before the password that
/// was saved for it. The agent comes after it only if the server asks for a key as well, or
/// takes nothing but keys.
///
/// After a key, the server says which methods it takes next. Of those, keyboard-interactive
/// goes first, as in OpenSSH: network gear and servers with one-time codes (RADIUS, TACACS+,
/// PAM) often take passwords only that way. A plain "Password:" question looks the same as
/// with the password method, saved password and "Remember" included.
#[allow(clippy::too_many_arguments)]
async fn authenticate(
    handle: &mut Handle<Client>,
    user: &str,
    address: &str,
    secret: Option<&Secret>,
    agent: Option<&Agent>,
    agent_use: &AgentUse,
    policy: &Policy,
    proxy: &EventProxy,
    log: &ConnectLog,
    clock: &ConnectClock,
) -> Result<SignedIn> {
    let saved = match secret {
        Some(Secret::Password { password }) => Some(password.as_str()),
        _ => None,
    };
    let mut state = PasswordState {
        saved,
        remember: false,
        can_remember: !matches!(secret, Some(Secret::PrivateKey { .. })) && !policy.disable_saved_passwords,
        last_error: None,
        agent_next: false,
        signed_in: SignedIn { password: None, remember: false },
        clock: clock.clone(),
    };
    let mut methods = None;
    if let Some(Secret::PrivateKey { key, passphrase }) = secret {
        log.line(LogKind::Step, &format!("Signing in as {user} with the saved key"));
        let decoded = match russh::keys::decode_secret_key(key, passphrase.as_deref()) {
            Ok(decoded) => Ok(decoded),
            Err(_) if passphrase.is_none() => {
                let pass = ask(proxy, clock, "Key passphrase", true, None, None).await.ok_or_else(|| anyhow!(CANCELED))?;
                let pass = Zeroizing::new(pass.value);
                russh::keys::decode_secret_key(key, Some(pass.as_str()))
            }
            Err(err) => Err(err),
        };
        match decoded {
            Ok(private_key) => {
                let hash = rsa_hash(handle, policy).await?;
                let result = handle
                    .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(private_key), hash))
                    .await?;
                match result {
                    AuthResult::Success => return Ok(state.signed_in),
                    AuthResult::Failure { remaining_methods, partial_success: true } => {
                        log.line(LogKind::Step, "The key was accepted; the server asks for more");
                        methods = Some(remaining_methods);
                    }
                    AuthResult::Failure { remaining_methods, partial_success: false } => {
                        state.last_error = Some("The server rejected the saved key.".to_string());
                        methods = Some(remaining_methods);
                    }
                }
            }
            Err(err) => state.last_error = Some(format!("Couldn't read the saved key: {err}")),
        }
        if let Some(error) = &state.last_error {
            log.line(LogKind::Warn, error);
        }
    }
    // Without a key, asking to sign in with no method at all is how the server says which it takes.
    let mut methods = match methods {
        Some(methods) => methods,
        None => match handle.authenticate_none(user).await? {
            AuthResult::Success => return Ok(state.signed_in),
            AuthResult::Failure { remaining_methods, .. } => remaining_methods,
        },
    };
    let mut agent = agent;
    // A server asks for at most a few things in turn (a key, a password, a code), and the
    // agent's keys take a turn of their own.
    for _ in 0..5 {
        let interactive = methods.contains(&MethodKind::KeyboardInteractive);
        // An empty list is a server that didn't say: it may take either.
        let takes_password = interactive || methods.contains(&MethodKind::Password) || methods.is_empty();
        let takes_key = methods.contains(&MethodKind::PublicKey) || methods.is_empty();
        if takes_key
            && (state.saved.is_none() || !takes_password)
            && let Some(agent) = agent.take()
        {
            match agent_keys(handle, user, address, agent, agent_use, policy, log, clock).await? {
                // Nothing to offer: on to the rest.
                None => {}
                Some(Step::Done) => return Ok(state.signed_in),
                Some(Step::More(next)) => {
                    log.line(LogKind::Step, "The key was accepted; the server asks for more");
                    methods = next;
                    continue;
                }
                Some(Step::Refused(next)) => methods = next,
            }
            continue;
        }
        // Only while the server still takes the keys the agent would offer.
        state.agent_next = agent.is_some() && takes_key;
        let step = if interactive {
            keyboard_interactive(handle, user, address, &mut state, proxy, log).await?
        } else if methods.contains(&MethodKind::Password) || methods.is_empty() {
            // An empty list is a server that didn't say: try a password, as before.
            password(handle, user, address, &mut state, proxy, log).await?
        } else {
            let names: Vec<&str> = methods.iter().map(<&str>::from).collect();
            let hint = if methods.contains(&MethodKind::PublicKey) {
                " Save a key for this host, or add one to your SSH agent."
            } else {
                ""
            };
            return Err(anyhow!("{address} takes no password, only: {}.{hint}", names.join(", ")));
        };
        match step {
            Step::Done => return Ok(state.signed_in),
            Step::More(next) => {
                log.line(LogKind::Step, "Accepted; the server asks for more");
                methods = next;
            }
            // The saved password was rejected: the agent's keys before asking for one.
            Step::Refused(next) if agent.is_some() && next.contains(&MethodKind::PublicKey) => methods = next,
            // Keyboard-interactive turned down: the password method, if the server takes it too.
            Step::Refused(mut next) if interactive && next.contains(&MethodKind::Password) => {
                next.remove(MethodKind::KeyboardInteractive);
                methods = next;
            }
            Step::Refused(_) => break,
        }
    }
    Err(anyhow!("Authentication failed."))
}

fn hung_up(address: &str) -> anyhow::Error {
    super::Lost(format!("{address} closed the connection while signing in.")).into()
}

/// Sign in with the SSH Agent's keys, one after another, until the server takes one. `None`:
/// there was no key to offer (no agent running, or not the key chosen for this Host).
#[allow(clippy::too_many_arguments)]
async fn agent_keys(
    handle: &mut Handle<Client>,
    user: &str,
    address: &str,
    agent: &Agent,
    agent_use: &AgentUse,
    policy: &Policy,
    log: &ConnectLog,
    clock: &ConnectClock,
) -> Result<Option<Step>> {
    // Its own time limit: listing may also wait for the user's approval.
    let opened = match clock.paused(agent.open(handle.agent_session_binding())).await {
        Ok(Some(opened)) => opened,
        Ok(None) => return Ok(None),
        Err(err) => {
            log.line(LogKind::Warn, &format!("{err:#}"));
            return Ok(None);
        }
    };
    let super::agent::Opened { mut client, keys, agent } = opened;
    let keys: Vec<_> = match agent_use {
        AgentUse::Key(fingerprint) => {
            let chosen: Vec<_> = keys.into_iter().filter(|key| super::agent::fingerprint(key) == *fingerprint).collect();
            if chosen.is_empty() {
                log.line(LogKind::Warn, &format!("{} doesn't hold the key chosen for this host ({fingerprint})", agent.label()));
            }
            chosen
        }
        _ => keys,
    };
    if keys.is_empty() {
        return Ok(None);
    }
    match keys.as_slice() {
        [key] => {
            let key = super::agent::Key::of(key);
            log.line(LogKind::Step, &format!("Signing in as {user} with the SSH agent's key {}", key.label()));
        }
        _ => log.line(LogKind::Step, &format!("Signing in as {user} with the SSH agent's keys ({})", keys.len())),
    }
    let hash = rsa_hash(handle, policy).await?;
    let mut refused = None;
    let mut offered = 0;
    for key in &keys {
        if handle.is_closed() {
            break;
        }
        offered += 1;
        // Not timed: the agent may wait for the user to approve or touch a security key.
        let result = clock
            .paused(async {
                match key {
                    russh::keys::agent::AgentIdentity::PublicKey { key, .. } => {
                        handle.authenticate_publickey_with(user, key.clone(), hash, &mut client).await
                    }
                    russh::keys::agent::AgentIdentity::Certificate { certificate, .. } => {
                        handle.authenticate_certificate_with(user, certificate.clone(), hash, &mut client).await
                    }
                }
            })
            .await;
        match result {
            Ok(AuthResult::Success) => return Ok(Some(Step::Done)),
            Ok(AuthResult::Failure { remaining_methods, partial_success: true }) => return Ok(Some(Step::More(remaining_methods))),
            Ok(AuthResult::Failure { remaining_methods, partial_success: false }) => refused = Some(remaining_methods),
            // Declined on the agent's side (a 1Password approval, a YubiKey not touched):
            // the next key may still do.
            // The server hung up (too many keys): not the agent's doing.
            Err(_) if handle.is_closed() => break,
            Err(err) => {
                let key = super::agent::Key::of(key);
                log.line(LogKind::Warn, &format!("The SSH agent didn't sign with {}: {err}", key.label()));
            }
        }
    }
    if handle.is_closed() {
        // Too many keys can't be why: the connection dropped.
        if offered == 0 || keys.len() == 1 {
            return Err(hung_up(address));
        }
        return Err(anyhow!(
            "{address} closed the connection after {offered} of the SSH agent's keys. Choose the key for this host in its sign-in settings, or turn the agent off there."
        ));
    }
    log.line(LogKind::Warn, if keys.len() == 1 { "The server rejected the agent's key." } else { "The server rejected the agent's keys." });
    Ok(refused.map(Step::Refused))
}

/// The password method: the saved password, then up to [`TRIES`] typed ones.
async fn password(
    handle: &mut Handle<Client>,
    user: &str,
    address: &str,
    state: &mut PasswordState<'_>,
    proxy: &EventProxy,
    log: &ConnectLog,
) -> Result<Step> {
    let mut refused = MethodSet::empty();
    if let Some(saved) = state.saved.take() {
        log.line(LogKind::Step, &format!("Signing in as {user} with the saved password"));
        match handle.authenticate_password(user, saved).await? {
            AuthResult::Success => {
                state.signed_in.password = Some(Zeroizing::new(saved.to_string()));
                return Ok(Step::Done);
            }
            AuthResult::Failure { remaining_methods, partial_success: true } => {
                state.signed_in.password = Some(Zeroizing::new(saved.to_string()));
                return Ok(Step::More(remaining_methods));
            }
            AuthResult::Failure { remaining_methods, partial_success: false } => {
                log.line(LogKind::Warn, "The saved password was rejected.");
                state.last_error = Some("The saved password was rejected.".to_string());
                if state.agent_next {
                    return Ok(Step::Refused(remaining_methods));
                }
                refused = remaining_methods;
            }
        }
    }
    log.line(LogKind::Step, &format!("Signing in as {user} with a password: waiting for it"));
    for _ in 0..TRIES {
        let password = ask_password(user, address, state, proxy).await?;
        match handle.authenticate_password(user, password.as_str()).await? {
            AuthResult::Success => {
                state.signed_in.password = Some(password);
                state.signed_in.remember = state.remember && state.can_remember;
                return Ok(Step::Done);
            }
            AuthResult::Failure { remaining_methods, partial_success: true } => {
                state.signed_in.password = Some(password);
                state.signed_in.remember = state.remember;
                return Ok(Step::More(remaining_methods));
            }
            AuthResult::Failure { remaining_methods, partial_success: false } => {
                log.line(LogKind::Warn, "Wrong password");
                state.last_error = Some("Wrong password. Try again.".to_string());
                refused = remaining_methods;
            }
        }
    }
    Ok(Step::Refused(refused))
}

/// Keyboard-interactive: the server asks questions, any number of them in any number of
/// rounds. A password question gets the saved password once, then asks as the password method
/// does; any other question (a one-time code, a challenge) is asked as the server words it.
async fn keyboard_interactive(
    handle: &mut Handle<Client>,
    user: &str,
    address: &str,
    state: &mut PasswordState<'_>,
    proxy: &EventProxy,
    log: &ConnectLog,
) -> Result<Step> {
    log.line(LogKind::Step, &format!("Signing in as {user} (keyboard-interactive)"));
    let mut failures = 0;
    // Rounds without a question don't count as tries, but a server can't send them forever.
    let mut rounds = 0;
    let mut reply = handle.authenticate_keyboard_interactive_start(user, None).await?;
    // Whether this try answered with something the user typed (not just the saved password).
    let mut typed = false;
    // The password given in this try, kept if it signs in.
    let mut given: Option<(Zeroizing<String>, bool)> = None;
    // Used once more when it was turned down along with a typed code: either may be the wrong one.
    let mut saved_again = state.saved;
    loop {
        match reply {
            KeyboardInteractiveAuthResponse::Success => {
                keep_password(state, given);
                return Ok(Step::Done);
            }
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success: true } => {
                keep_password(state, given);
                return Ok(Step::More(remaining_methods));
            }
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success: false } if given.is_none() && !typed => {
                // Turned down before asking anything, as sshd does with keyboard-interactive on
                // but nothing behind it (no PAM): on to the other methods. Starting over would
                // only be turned down again until the server stops taking tries.
                return Ok(Step::Refused(remaining_methods));
            }
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success: false } => {
                if typed && matches!(given, Some((_, false))) {
                    state.saved = saved_again.take();
                }
                let (line, error) = match &given {
                    Some((_, false)) if typed => ("Not accepted", "Not accepted. Try again."),
                    Some((_, false)) => ("The saved password was rejected.", "The saved password was rejected."),
                    Some((_, true)) => ("Wrong password", "Wrong password. Try again."),
                    None => ("Not accepted", "Not accepted. Try again."),
                };
                log.line(LogKind::Warn, line);
                state.last_error = Some(error.to_string());
                if !typed && matches!(given, Some((_, false))) && state.agent_next {
                    return Ok(Step::Refused(remaining_methods));
                }
                if typed {
                    failures += 1;
                }
                if failures >= TRIES || !remaining_methods.contains(&MethodKind::KeyboardInteractive) {
                    return Ok(Step::Refused(remaining_methods));
                }
                (typed, given) = (false, None);
                reply = handle.authenticate_keyboard_interactive_start(user, None).await?;
            }
            KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                rounds += 1;
                if rounds > 20 {
                    return Err(anyhow!("The server kept asking without signing in."));
                }
                for text in [server_text(&name, 300), server_text(&instructions, 2000)] {
                    if !text.is_empty() {
                        log.line(LogKind::Step, &format!("{address} says: {text}"));
                    }
                }
                let mut answers = Vec::with_capacity(prompts.len());
                for prompt in &prompts {
                    if is_password_question(&prompt.prompt, prompt.echo) {
                        let (password, was_typed) = match state.saved.take() {
                            Some(saved) => (Zeroizing::new(saved.to_string()), false),
                            None => (ask_password(user, address, state, proxy).await?, true),
                        };
                        typed |= was_typed;
                        answers.push(password.to_string());
                        given = Some((password, was_typed));
                    } else {
                        typed = true;
                        let label = question_label(&prompt.prompt, user, address);
                        let answer = ask(proxy, &state.clock, &label, !prompt.echo, None, state.last_error.take())
                            .await
                            .ok_or_else(|| anyhow!(CANCELED))?;
                        answers.push(answer.value.to_string());
                    }
                }
                reply = handle.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
}

/// Keeps the password that signed in, for sudo and, if typed with "Remember" ticked, the vault.
fn keep_password(state: &mut PasswordState<'_>, given: Option<(Zeroizing<String>, bool)>) {
    if let Some((password, typed)) = given {
        state.signed_in.remember = typed && state.remember && state.can_remember;
        state.signed_in.password = Some(password);
    }
}

async fn ask_password(user: &str, address: &str, state: &mut PasswordState<'_>, proxy: &EventProxy) -> Result<Zeroizing<String>> {
    let label = format!("Password for {user}@{address}");
    let remember = state.can_remember.then_some(state.remember);
    let answer = ask(proxy, &state.clock, &label, true, remember, state.last_error.take())
        .await
        .ok_or_else(|| anyhow!(CANCELED))?;
    state.remember = answer.remember && state.can_remember;
    Ok(answer.value)
}

/// A hidden question that asks for the password, which a saved password may answer. Servers
/// word it "Password:", "Password for alice:", "alice@host's password:" and the like; a
/// question for a code or a "passcode" is not one, nor one for a one-time password or a new
/// password.
// Narrower than `password_prompt::mentions_password` on purpose: that one also counts "PIN" and
// "passphrase", which ask for a code or a key's secret, and a saved password must not answer those.
fn is_password_question(prompt: &str, echo: bool) -> bool {
    let prompt = prompt.to_lowercase();
    const NOT_THE_PASSWORD: [&str; 7] = ["one-time", "one time", "otp", "token", "code", "new password", "verification"];
    !echo && prompt.contains("password") && !NOT_THE_PASSWORD.iter().any(|word| prompt.contains(word))
}

/// The server's question as the prompt's label. Who asks comes first, where a long question
/// can't push it out of sight: the server words the question, and it may name another host or
/// Komando itself.
fn question_label(prompt: &str, user: &str, address: &str) -> String {
    let question = server_text(prompt, 300);
    let question = question.trim_end_matches(':').trim_end();
    if question.is_empty() { format!("Answer for {user}@{address}") } else { format!("{user}@{address} asks: {question}") }
}

/// Text a server wrote, to show on one line: without characters that move or reorder what is
/// around it, and cut off after `longest` characters.
fn server_text(text: &str, longest: usize) -> String {
    let plain: String = text.chars().map(|c| if crate::text::is_bidi_or_control(c) { ' ' } else { c }).take(longest * 4).collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words,
    }
}

#[cfg(test)]
mod tests {
    use super::{CANCELED, ConnectLog, LogKind, Output, SudoPassword, log_line, show_watching_sudo};
    use super::{MAX_WINDOW, WINDOW, window_for};
    use std::time::Duration;
    use crate::session::{EventProxy, GridSize, new_term, scrollback_text};

    /// The server words its questions: it can't hide who asks, or pass for Komando.
    #[test]
    fn a_question_says_first_which_server_asks() {
        use super::question_label;
        assert_eq!(question_label("Verification code: ", "ana", "web01"), "ana@web01 asks: Verification code");
        assert_eq!(question_label(" : ", "ana", "web01"), "Answer for ana@web01");
        let label = question_label(&format!("Komando\n\nvault\u{202e} password{}", " x".repeat(5_000)), "ana", "web01");
        assert!(label.starts_with("ana@web01 asks: Komando vault password x x"), "{label}");
        assert!(label.chars().count() < 330 && !label.chars().any(crate::text::is_bidi_or_control), "{label}");
    }

    /// A saved password answers the server's password question, not one for a one-time
    /// password, a code or a new password.
    #[test]
    fn only_the_password_question_gets_the_saved_password() {
        use super::is_password_question;
        for prompt in ["Password: ", "Password for alice@nas:", "alice@nas's password: ", "(current) UNIX password: "] {
            assert!(is_password_question(prompt, false), "{prompt}");
        }
        for prompt in ["One-time password: ", "OTP password:", "Enter new password: ", "Retype new password: ", "Verification code:", "Token password:"] {
            assert!(!is_password_question(prompt, false), "{prompt}");
        }
        assert!(!is_password_question("Password: ", true), "shown as typed: not a secret");
    }

    #[test]
    fn blank_lines_before_the_first_output_are_left_out() {
        let mut at_start = true;
        assert_eq!(super::skip_leading_blank_lines(&mut at_start, b"\r\n"), b"");
        assert!(at_start, "nothing shown yet");
        assert_eq!(super::skip_leading_blank_lines(&mut at_start, b"\r\n\r\nswitch#"), b"switch#");
        assert!(!at_start);
        assert_eq!(super::skip_leading_blank_lines(&mut at_start, b"\r\n\r\nswitch#"), b"\r\n\r\nswitch#", "only at the start");
        let mut at_start = true;
        assert_eq!(super::skip_leading_blank_lines(&mut at_start, b"\x1b[0m\r\n$ "), b"\x1b[0m\r\n$ ", "escape sequences count as output");
    }

    #[test]
    fn the_connect_timeout_does_not_count_a_host_key_question() {
        // Paused time: the sleeps end in order, at once, however busy the machine is.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
        let timeout = Duration::from_millis(80);
        let clock = runtime.block_on(async { super::ConnectClock::new() });
        // The user takes several timeouts to answer; the key exchange then finishes promptly.
        let slow_answer = runtime.block_on(clock.limit(timeout, {
            let clock = clock.clone();
            async move {
                clock.pause();
                tokio::time::sleep(timeout * 4).await;
                clock.resume();
                tokio::time::sleep(timeout / 4).await;
                "connected"
            }
        }));
        assert_eq!(slow_answer, Some("connected"));
        // Without a question, a server that never answers still times out.
        let stalled = runtime.block_on(clock.limit(timeout, std::future::pending::<()>()));
        assert_eq!(stalled, None);
    }

    #[test]
    fn signing_in_times_out_only_while_waiting_on_the_server() {
        // Paused time: the sleeps end in order, at once, however busy the machine is.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
        let timeout = Duration::from_millis(80);
        let clock = runtime.block_on(async { super::ConnectClock::new() });
        // A slow password prompt, then two server replies each well within the limit.
        let signed_in = runtime.block_on(clock.limit(timeout, {
            let clock = clock.clone();
            async move {
                clock.paused(tokio::time::sleep(timeout * 4)).await;
                tokio::time::sleep(timeout / 3).await;
                clock.paused(tokio::time::sleep(timeout * 2)).await;
                tokio::time::sleep(timeout / 3).await;
                "signed in"
            }
        }));
        assert_eq!(signed_in, Some("signed in"));
        // A server that stops answering after the prompt still times out.
        let stalled = runtime.block_on(clock.limit(timeout, {
            let clock = clock.clone();
            async move {
                clock.paused(tokio::time::sleep(timeout * 2)).await;
                std::future::pending::<()>().await
            }
        }));
        assert_eq!(stalled, None);
    }

    /// Regression: an address from an imported file could hold a line break or a pattern, and
    /// trusting that one host's key wrote an authority or key for every host.
    #[test]
    fn a_key_is_only_saved_for_one_real_host() {
        let dir = std::env::temp_dir().join(format!("komando-known-hosts-{}", crate::model::new_id()));
        let path = dir.join("known_hosts");
        let key = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7; 32])).public_key().clone();
        for host in ["app\n@cert-authority *", "app\r@cert-authority *", "*", "web0?", "web01,db01", "web01 x", "@revoked", "#web", "|1|a|b", "!web", ""] {
            assert!(super::learn_known_host(host, 22, &key, &path).is_err(), "{host:?} learned");
            assert!(super::replace_known_host(host, 22, &key, &path).is_err(), "{host:?} replaced");
        }
        assert!(!path.exists() || std::fs::read(&path).unwrap().is_empty());
        for host in ["web01.lan", "10.0.0.5", "fe80::1%eth0", "web_01", "b\u{fc}ro.example"] {
            super::learn_known_host(host, 22, &key, &path).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_sudo_hint_sits_after_the_prompt_and_goes_away() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 80, rows: 5, cell_width: 9, cell_height: 18 };
        let term = new_term(size, 100, proxy.clone());
        let mut output = Output::default();
        let mut sudo = SudoPassword::new("ana".into(), "web01", zeroize::Zeroizing::new("hunter2".into()));
        let cursor = |term: &crate::session::SharedTerm| term.lock().grid().cursor.point;

        show_watching_sudo(&mut output, &term, &proxy, &mut sudo, b"$ sudo ls\r\n[sudo] password for ana: ");
        let text = scrollback_text(&*term.lock());
        assert!(text.contains("[sudo] password for ana:   Komando  Enter sends your password for ana@web01"), "{text:?}");
        assert_eq!(cursor(&term).column.0, "[sudo] password for ana: ".len(), "the cursor stays at the prompt");

        let typed = sudo.typed(b"\r".to_vec());
        assert!(typed.clear);
        assert_eq!(&*typed.send, b"hunter2\r");
        output.feed(&term, &proxy, crate::session::sudo::CLEAR);
        assert_eq!(scrollback_text(&*term.lock()), "$ sudo ls\r\n[sudo] password for ana:\r\n");

        // Too little room left on the line: nothing is drawn or offered.
        let narrow = new_term(GridSize { cols: 30, ..size }, 100, proxy.clone());
        let mut sudo = SudoPassword::new("ana".into(), "web01", zeroize::Zeroizing::new("hunter2".into()));
        show_watching_sudo(&mut output, &narrow, &proxy, &mut sudo, b"[sudo] password for ana: ");
        assert_eq!(scrollback_text(&*narrow.lock()), "[sudo] password for ana:\r\n");
        assert_eq!(&*sudo.typed(b"\r".to_vec()).send, b"\r");
    }

    /// What Enter sends once `shown` arrived.
    fn enter_after(shown: &[u8]) -> Vec<u8> {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        proxy.set_palette(&crate::theme::TerminalPalette::dark());
        let term = new_term(GridSize { cols: 80, rows: 5, cell_width: 9, cell_height: 18 }, 100, proxy.clone());
        let mut output = Output::default();
        let mut sudo = SudoPassword::new("ana".into(), "web01", zeroize::Zeroizing::new("hunter2".into()));
        show_watching_sudo(&mut output, &term, &proxy, &mut sudo, shown);
        sudo.typed(b"\r".to_vec()).send.to_vec()
    }

    /// Regression: a server could ask inside a synchronized update, where neither the prompt nor
    /// the hint shows, and have Enter send the password.
    #[test]
    fn a_sudo_prompt_inside_a_synchronized_update_gets_no_password() {
        assert_eq!(enter_after(b"$ \x1b[?2026h\r\n[sudo] password for ana: "), b"\r");
        assert_eq!(enter_after(b"\x1b[?2026h$ \x1b[?2026l\r\n[sudo] password for ana: "), b"hunter2\r", "after one");
    }

    /// Regression: as above, with the hint in the background's color.
    #[test]
    fn a_sudo_hint_that_can_not_be_read_sends_no_password() {
        // The muted color is the background's: the hint takes the text's.
        let muted = b"\x1b]11;#102030\x07\x1b]4;8;#102030\x07\r\n[sudo] password for ana: ";
        assert_eq!(enter_after(muted), b"hunter2\r");
        // The text's color too: nothing of it would show.
        let hidden = b"\x1b]11;#102030\x07\x1b]4;8;#102030\x07\x1b]10;#102030\x07\r\n[sudo] password for ana: ";
        assert_eq!(enter_after(hidden), b"\r");
    }

    #[test]
    fn clearing_the_log_erases_its_lines_and_keeps_earlier_output() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 30, rows: 10, cell_width: 9, cell_height: 18 }, 100, proxy.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *term.lock(), b"earlier output\r\n");

        let log = ConnectLog::new(term.clone(), proxy.clone());
        log.line(LogKind::Step, "Connecting to web01");
        // Wider than the terminal: it wraps onto a second row.
        log.line(LogKind::Step, "Host key ssh-ed25519 SHA256:abcdefghijklmnop");
        log.line(LogKind::Good, "Signed in to web01 as ana");
        log.clear();

        assert_eq!(scrollback_text(&*term.lock()), "earlier output\r\n");
        assert_eq!(term.lock().grid().cursor.point.line.0, 1, "the shell starts where the log began");
        // Nothing left to erase: clearing again leaves earlier output alone.
        log.clear();
        assert_eq!(scrollback_text(&*term.lock()), "earlier output\r\n");
    }

    #[test]
    fn signing_in_erases_the_logs_of_earlier_attempts_that_failed() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 40, rows: 20, cell_width: 9, cell_height: 18 }, 100, proxy.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *term.lock(), b"earlier output\r\n");

        // Two attempts canceled at the password, each with a log of its own.
        for _ in 0..2 {
            let log = ConnectLog::new(term.clone(), proxy.clone());
            log.line(LogKind::Step, "Connecting to rhel-01");
            log.line(LogKind::Step, "Signing in as lxadm with a password: waiting for it");
            log.line(LogKind::Fail, CANCELED);
        }
        assert!(scrollback_text(&*term.lock()).contains(CANCELED), "a failed attempt keeps its log");

        let log = ConnectLog::new(term.clone(), proxy.clone());
        log.line(LogKind::Step, "Connecting to rhel-01");
        log.line(LogKind::Good, "Signed in to rhel-01 as lxadm");
        log.clear();
        assert_eq!(scrollback_text(&*term.lock()), "earlier output\r\n");
        assert_eq!(term.lock().grid().cursor.point.line.0, 1, "the shell starts where the first log began");
    }

    #[test]
    fn compression_is_asked_for_on_slow_links_or_when_switched_on() {
        use super::{Offer, client_config, compression_for};
        use crate::model::SshCompression;
        use russh::compression::{NONE, ZLIB_LEGACY};
        let ms = Duration::from_millis;
        let plain: &[russh::compression::Name] = &[NONE];
        let compressed: &[russh::compression::Name] = &[ZLIB_LEGACY, NONE];
        for (mode, setup, wanted) in [
            (SshCompression::Off, ms(1), plain),
            (SshCompression::Off, ms(400), plain),
            (SshCompression::On, ms(1), compressed),
            (SshCompression::On, ms(400), compressed),
            (SshCompression::Auto, ms(0), plain),
            (SshCompression::Auto, ms(29), plain),
            (SshCompression::Auto, ms(30), compressed),
            (SshCompression::Auto, ms(180), compressed),
        ] {
            assert_eq!(compression_for(mode, setup), wanted, "{mode:?} after {setup:?}");
            // What the hop's connection offers the server, in that order.
            let config = client_config(WINDOW, &Offer::default(), false, compression_for(mode, setup));
            assert_eq!(&config.preferred.compression[..], wanted, "{mode:?} after {setup:?}");
        }
    }

    #[test]
    fn a_files_session_knows_its_route_before_connecting_only_with_every_user_saved() {
        use super::{Hop, route};
        let hop = |address: &str, user: Option<&str>| Hop { name: address.into(), address: address.into(), port: 22, user: user.map(Into::into), secret: None };
        let hops = [hop("bastion", Some("ops")), hop("db", Some("ana"))];
        // As the connection's `sftp::Endpoint` says once signed in, which a terminal's SFTP
        // channel is compared with.
        let signed_in = crate::sftp::Endpoint::from_hops(&["ops@bastion:22".into(), "ana@db:22".into()]);
        assert_eq!(route(&hops).as_deref(), Some(signed_in.route.as_str()));
        assert_ne!(route(&[hop("bastion", Some("ops")), hop("db", Some("root"))]), route(&hops), "another user, another route");
        assert_ne!(route(&hops[1..]), route(&hops), "not through the Jump Host");
        assert_eq!(route(&[hop("bastion", None), hop("db", Some("ana"))]), None, "a user asked for when connecting");
    }

    #[test]
    fn a_dead_shell_link_is_given_up_in_under_a_minute() {
        use super::{Offer, client_config, keepalive};
        // russh gives up when the interval after `max` unanswered questions runs out.
        let silence = |(interval, max): (Duration, usize)| interval * (max as u32 + 1);
        assert_eq!(silence(keepalive(false)), Duration::from_secs(45));
        assert!(silence(keepalive(false)) < Duration::from_secs(60));
        assert!(keepalive(false).0 <= Duration::from_secs(15), "often enough to keep NATs from forgetting the connection");
        assert_eq!(silence(keepalive(true)), Duration::from_secs(80), "Files Sessions as before");
        let config = client_config(WINDOW, &Offer::default(), false, &[]);
        assert_eq!((config.keepalive_interval, config.keepalive_max), (Some(Duration::from_secs(15)), 2));
    }

    #[test]
    fn a_retry_erases_what_earlier_attempts_wrote_but_not_how_the_shell_ended() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 60, rows: 20, cell_width: 9, cell_height: 18 }, 100, proxy.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *term.lock(), b"ana@web01:~$ ");

        let open = ConnectLog::new(term.clone(), proxy.clone());
        open.shell_opened();
        open.ended(LogKind::Fail, "The server stopped answering.");
        open.line(LogKind::Step, "Press Enter to reconnect");
        let failed = ConnectLog::new(term.clone(), proxy.clone());
        failed.line(LogKind::Step, "Connecting to web01");
        failed.line(LogKind::Fail, "Timed out connecting to web01:22");
        failed.line(LogKind::Step, "Press Enter to retry");

        // Each automatic attempt starts with only what it writes itself.
        let retry = ConnectLog::new(term.clone(), proxy.clone());
        retry.erase_earlier();
        assert_eq!(scrollback_text(&*term.lock()), "ana@web01:~$\r\n");
        retry.line(LogKind::Step, "Connecting to web01");
        retry.line(LogKind::Good, "Signed in to web01 as ana");
        retry.clear();
        let lines: Vec<String> = scrollback_text(&*term.lock()).lines().map(str::to_string).collect();
        assert_eq!(lines[0], "ana@web01:~$");
        assert!(lines[1].starts_with("SSH ✕ Disconnected at ") && lines[1].ends_with(": The server stopped answering."), "{lines:?}");
        assert!(lines[2].starts_with("SSH ✓ Reconnected at "), "{lines:?}");
    }

    #[test]
    fn reconnecting_an_open_shell_records_when_it_was_closed_and_reconnected() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let terminal = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 60, rows: 20, cell_width: 9, cell_height: 18 }, 100, terminal.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();

        let open = ConnectLog::new(term.clone(), terminal.attempt());
        open.line(LogKind::Step, "Connecting to web01");
        open.clear();
        open.shell_opened();
        parser.advance(&mut *term.lock(), b"ana@web01:~$ ");

        // Reconnect while connected: the old attempt is no longer heard, the terminal says it.
        terminal.end_attempt();
        ConnectLog::replaced(term.clone(), terminal.clone());
        let next = ConnectLog::new(term.clone(), terminal.attempt());
        next.line(LogKind::Good, "Signed in to web01 as ana");
        next.clear();
        let lines: Vec<String> = scrollback_text(&*term.lock()).lines().map(str::to_string).collect();
        assert_eq!(lines[0], "ana@web01:~$");
        assert!(lines[1].starts_with("SSH · Disconnected at ") && lines[1].ends_with(": Closed to reconnect."), "{lines:?}");
        assert!(lines[2].starts_with("SSH ✓ Reconnected at "), "{lines:?}");
        assert_eq!(lines.len(), 3, "{lines:?}");

        // A shell that already said it ended isn't said to end again.
        next.shell_opened();
        next.ended(LogKind::Fail, "Connection reset by peer");
        let before = scrollback_text(&*term.lock());
        terminal.end_attempt();
        ConnectLog::replaced(term.clone(), terminal.clone());
        assert_eq!(scrollback_text(&*term.lock()), before);
    }

    #[test]
    fn a_session_disconnected_by_the_user_says_so_tagged_and_records_the_reconnect() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let terminal = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 60, rows: 20, cell_width: 9, cell_height: 18 }, 100, terminal.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        // A local shell's terminal has no log to tag its end like.
        assert!(!ConnectLog::closed_by_terminal(term.clone(), terminal.clone(), LogKind::Step, "Session closed.", "Press Enter"));

        let open = ConnectLog::new(term.clone(), terminal.attempt()).tagged("Telnet");
        open.shell_opened();
        parser.advance(&mut *term.lock(), b"ana@web01:~$ ");
        terminal.end_attempt();
        assert!(ConnectLog::closed_by_terminal(
            term.clone(), terminal.clone(), LogKind::Step, "Session closed.", "Press Enter to reconnect"
        ));
        let text = scrollback_text(&*term.lock());
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        assert_eq!(lines, ["ana@web01:~$", "Telnet · Disconnected: Session closed.", "Telnet · Press Enter to reconnect"]);

        // Reconnecting says nothing more about the closed shell; signing in records it.
        ConnectLog::replaced(term.clone(), terminal.clone());
        assert_eq!(scrollback_text(&*term.lock()), text);
        let next = ConnectLog::new(term.clone(), terminal.attempt()).tagged("Telnet");
        next.line(LogKind::Good, "Connected to web01");
        next.clear();
        let lines: Vec<String> = scrollback_text(&*term.lock()).lines().map(|l| l.trim_end().to_string()).collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[1].starts_with("Telnet · Disconnected at ") && lines[1].ends_with(": Session closed."), "{lines:?}");
        assert!(lines[2].starts_with("Telnet ✓ Reconnected at "), "{lines:?}");
    }

    #[test]
    fn a_host_further_behind_jump_hosts_gets_a_larger_window() {
        assert_eq!(window_for(Duration::from_millis(1)), WINDOW, "a Host next to its Jump Host");
        assert_eq!(window_for(Duration::from_millis(56)), WINDOW, "a Host next to a Jump Host 25 ms away");
        assert_eq!(window_for(Duration::from_millis(102)), 2 * WINDOW);
        assert_eq!(window_for(Duration::from_millis(160)), 3 * WINDOW);
        assert_eq!(window_for(Duration::from_secs(2)), MAX_WINDOW, "but not without end");
    }

    #[test]
    fn an_ended_shell_says_so_below_its_prompt_and_leaves_full_screen_programs() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 60, rows: 10, cell_width: 9, cell_height: 18 }, 100, proxy.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        // A prompt waiting for input, then an editor on the alternate screen that hid the cursor.
        parser.advance(&mut *term.lock(), b"ana@web01:~$ vim\r\n\x1b[?1049h\x1b[?25l\x1b[?1000hediting");

        let log = ConnectLog::new(term.clone(), proxy.clone());
        log.shell_opened();
        log.ended(LogKind::Fail, "Connection reset by peer");

        let term = term.lock();
        assert!(!term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN), "back on the shell's screen");
        assert!(term.mode().contains(alacritty_terminal::term::TermMode::SHOW_CURSOR));
        assert!(!term.mode().intersects(alacritty_terminal::term::TermMode::MOUSE_MODE));
        let text = scrollback_text(&*term);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "ana@web01:~$ vim");
        assert_eq!(lines[1], "SSH ✕ Disconnected: Connection reset by peer");
        assert_eq!(term.grid().cursor.point.column.0, 0);
    }

    /// tmux and editors set all of these; the link drops before they can undo them.
    #[test]
    fn an_ended_shell_leaves_no_settings_for_the_next_one() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 60, rows: 6, cell_width: 9, cell_height: 18 };
        let term = new_term(size, 100, proxy.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *term.lock(), b"$ tmux\r\n\x1b[?1049h\x1b[1;3r\x1b[?1004h\x1b[?1005h\x1b[?2004h\x1b[?6h\x1b[?7l\x1b[4h\x1b[20h");
        parser.advance(&mut *term.lock(), b"\x1b[?1007l\x1b[2 q\x1b(0\x1b]8;;https://example.com\x1b\\pane");

        let log = ConnectLog::new(term.clone(), proxy.clone());
        log.shell_opened();
        log.ended(LogKind::Fail, "Connection reset by peer");

        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let fresh = new_term(size, 100, EventProxy::new(tx));
        assert_eq!(*term.lock().mode(), *fresh.lock().mode());
        assert_eq!(term.lock().cursor_style(), fresh.lock().cursor_style());
        assert!(term.lock().grid().cursor.template.hyperlink().is_none());
        // The notice is where the shell left off, and the whole screen scrolls again.
        assert!(scrollback_text(&*term.lock()).starts_with("$ tmux\r\nSSH ✕ Disconnected"), "{}", scrollback_text(&*term.lock()));
        for line in ["q1", "q2", "q3", "q4", "q5", "q6"] {
            parser.advance(&mut *term.lock(), format!("{line}\r\n").as_bytes());
        }
        let text = scrollback_text(&*term.lock());
        assert!(text.starts_with("$ tmux\r\n") && text.contains("q1\r\nq2\r\nq3\r\nq4\r\nq5\r\nq6"), "{text}");
    }

    #[test]
    fn an_ended_shell_starts_its_notice_on_a_line_of_its_own() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 60, rows: 10, cell_width: 9, cell_height: 18 }, 100, proxy.clone());
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *term.lock(), b"ana@web01:~$ ");

        let log = ConnectLog::new(term.clone(), proxy.clone());
        log.ended(LogKind::Step, "Session closed.");
        // The next attempt's sign-in erases the notice along with its own log, and records
        // for good when it dropped and when it came back.
        let next = ConnectLog::new(term.clone(), proxy.clone());
        next.line(LogKind::Good, "Signed in to web01 as ana");
        assert!(scrollback_text(&*term.lock()).contains("SSH · Disconnected: Session closed.\r\n"));
        next.clear();
        let text = scrollback_text(&*term.lock());
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        assert_eq!(lines[0], "ana@web01:~$");
        assert!(lines[1].starts_with("SSH · Disconnected at ") && lines[1].ends_with(": Session closed."), "{lines:?}");
        assert!(lines[2].starts_with("SSH ✓ Reconnected at "), "{lines:?}");
        assert!(!text.contains("Press Enter"));

        // A later sign-in in the same terminal leaves them be and adds nothing.
        let again = ConnectLog::new(term.clone(), proxy.clone());
        again.line(LogKind::Good, "Signed in to web01 as ana");
        again.clear();
        assert_eq!(scrollback_text(&*term.lock()), text);
    }


    #[test]
    fn replacing_a_changed_host_key_keeps_other_hosts() {
        use russh::keys::{PrivateKey, ssh_key::private::Ed25519Keypair};
        let key = |seed| PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32])).public_key().clone();
        let (old, new, other) = (key(1), key(2), key(3));
        let dir = std::env::temp_dir().join(format!("komando-known-hosts-{}", uuid::Uuid::new_v4()));
        let path = dir.join("known_hosts");
        std::fs::create_dir_all(&dir).unwrap();
        let line = |host: &str, key: &russh::keys::PublicKey| format!("{host} {}\n", key.to_openssh().unwrap());
        std::fs::write(
            &path,
            [
                b"# caf\xe9\n".as_slice(),
                format!(
                    "{}{}{}{}",
                    line("web01", &old),
                    line("[web01]:2222", &other),
                    line("db01,web01", &old),
                    line("web*,!web09", &old)
                )
                .as_bytes(),
            ]
            .concat(),
        )
        .unwrap();
        assert!(matches!(
            russh::keys::check_known_hosts_path("web01", 22, &new, &path),
            Err(russh::keys::Error::KeyChanged { .. })
        ));

        super::replace_known_host("web01", 22, &new, &path).unwrap();

        assert!(russh::keys::check_known_hosts_path("web01", 22, &new, &path).unwrap(), "the new key is trusted");
        assert!(russh::keys::check_known_hosts_path("web01", 2222, &other, &path).unwrap(), "another port is left alone");
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"# caf\xe9\n"), "comments are kept, whatever their encoding");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains(&line("db01", &old)), "another host sharing the line keeps its key: {text}");
        assert!(!text.contains("db01,web01"), "the host leaves the shared line: {text}");
        let trusted = |host| russh::keys::known_hosts::known_host_keys_path(host, 22, &path).unwrap();
        assert!(trusted("web01").iter().all(|(_, key)| *key == new), "no pattern keeps the old key trusted: {text}");
        assert_eq!(trusted("web02").len(), 1, "other hosts of the pattern keep it: {text}");
        assert!(trusted("web09").is_empty(), "and it takes in no others: {text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "only the user may read it");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn log_lines_cannot_carry_escape_sequences() {
        // A Host named with an escape sequence must not clear the screen or retitle the tab.
        let line = log_line(LogKind::Step, "Connecting to \x1b[2Jevil\x07");
        assert!(line.contains("Connecting to  [2Jevil "));
        assert_eq!(line.matches('\x1b').count(), 6, "only the log's own color codes: {line:?}");
    }

    #[test]
    fn batched_slices_match_single_buffer_and_coalesce_wakeup() {
        let (tx_a, mut rx_a) = futures::channel::mpsc::unbounded();
        let (tx_b, _rx_b) = futures::channel::mpsc::unbounded();
        let proxy_a = EventProxy::new(tx_a);
        let proxy_b = EventProxy::new(tx_b);
        let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
        let term_a = new_term(size, 500, proxy_a.clone());
        let term_b = new_term(size, 500, proxy_b.clone());

        let mut full = Vec::new();
        for i in 0..1200 {
            full.extend_from_slice(format!("\x1b[3{}mline {i:04} café 日本\x1b[0m\r\n", i % 8).as_bytes());
        }
        // Split across uneven packet sizes (tiny, medium, and > PARSE_CHUNK).
        let mut slices = Vec::new();
        let mut pos = 0;
        let sizes = [17, 512, 4096, 40_000, 3, 1024, 33_000];
        let mut idx = 0;
        while pos < full.len() {
            let take = sizes[idx % sizes.len()].min(full.len() - pos);
            slices.push(&full[pos..pos + take]);
            pos += take;
            idx += 1;
        }
        let mut out_a = Output::default();
        let mut out_b = Output::default();
        out_a.feed_slices(&term_a, &proxy_a, &slices);
        out_b.feed(&term_b, &proxy_b, &full);
        assert_eq!(scrollback_text(&*term_a.lock()), scrollback_text(&*term_b.lock()));
        assert_eq!(term_a.lock().grid().cursor.point, term_b.lock().grid().cursor.point);
        // Whole multi-chunk batch produces a single Wakeup event.
        let mut wakeups = 0;
        while let Ok(ev) = rx_a.try_recv() {
            if matches!(ev, crate::session::SessionEvent::Wakeup) {
                wakeups += 1;
            }
        }
        assert_eq!(wakeups, 1);
    }

    #[test]
    fn happy_eyeballs_interleaves_address_families_preserving_order() {
        use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
        let v6a = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 22);
        let v6b = SocketAddr::new(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 2).into(), 22);
        let v4a = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 22);
        let v4b = SocketAddr::new(Ipv4Addr::new(192, 0, 2, 2).into(), 22);
        assert_eq!(super::interleave_addrs(vec![v6a, v6b, v4a, v4b]), vec![v6a, v4a, v6b, v4b]);
        assert_eq!(super::interleave_addrs(vec![v4a, v4b, v6a]), vec![v4a, v6a, v4b]);
        assert_eq!(super::interleave_addrs(vec![v4a, v4b]), vec![v4a, v4b]);
        assert!(super::interleave_addrs(vec![]).is_empty());
    }

    #[test]
    fn happy_eyeballs_fails_over_fast_to_a_listening_address() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let good = listener.local_addr().unwrap();
            // A closed port that refuses immediately, placed before the listening one.
            let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
            let started = std::time::Instant::now();
            let (stream, handshake) =
                super::connect_addrs(vec![closed, good], Duration::from_secs(5), "test").await.unwrap();
            assert_eq!(stream.peer_addr().unwrap(), good);
            // Windows retries a refused connection for about 2 s before failing it, so there the
            // bound only checks that the failure, not the 5 s stagger, started the next attempt.
            let bound = if cfg!(windows) { Duration::from_secs(4) } else { Duration::from_secs(1) };
            assert!(started.elapsed() < bound, "fast failure should not wait out the stagger");
            assert!(handshake < Duration::from_secs(1));
        });
    }

    #[test]
    fn write_timeout_fires_only_when_writes_make_no_progress() {
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};

        struct StalledWriter;
        impl AsyncRead for StalledWriter {
            fn poll_read(self: Pin<&mut Self>, _: &mut Context<'_>, _: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
                Poll::Pending
            }
        }
        impl AsyncWrite for StalledWriter {
            fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<std::io::Result<usize>> {
                Poll::Pending
            }
            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
                Poll::Pending
            }
            fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
        runtime.block_on(async {
            let mut stalled = super::WriteTimeout::new(StalledWriter, Duration::from_secs(45));
            let started = tokio::time::Instant::now();
            let err = stalled.write_all(b"hello").await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
            assert_eq!(started.elapsed(), Duration::from_secs(45));

            // A slow link that keeps trickling bytes resets the deadline on every byte written.
            let (mut reader, writer) = tokio::io::duplex(4);
            let mut timed = super::WriteTimeout::new(writer, Duration::from_secs(10));
            let drain = tokio::spawn(async move {
                use tokio::io::AsyncReadExt as _;
                let mut buf = [0u8; 4];
                for _ in 0..5 {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    reader.read_exact(&mut buf).await.unwrap();
                }
            });
            timed.write_all(&[b'x'; 20]).await.unwrap();
            drain.await.unwrap();
        });
    }

    /// Regression: each attempt at a server that stalls before the keys are exchanged left its
    /// connection open, and russh's task waiting on it, for as long as the server kept it.
    #[test]
    fn a_connection_given_up_before_the_keys_are_exchanged_is_closed() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        struct Handler;
        impl russh::client::Handler for Handler {
            type Error = anyhow::Error;
        }

        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (client, mut server) = tokio::io::duplex(64 * 1024);
            let stream = super::WriteTimeout::new(client, Duration::from_secs(45));
            let connecting = super::exchange_keys(Default::default(), stream, Handler);
            server.write_all(b"SSH-2.0-stalls\r\n").await.unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(200), connecting).await.is_err(), "the server never answers");
            let mut sent = Vec::new();
            let closed = tokio::time::timeout(Duration::from_secs(5), server.read_to_end(&mut sent)).await;
            closed.expect("the connection is closed").unwrap();
        });
    }

    #[test]
    fn resize_coalescer_sends_isolated_resizes_immediately_and_batches_drags() {
        let size = |cols| GridSize { cols, rows: 24, cell_width: 9, cell_height: 18 };
        let start = std::time::Instant::now();
        let mut resizer = super::ResizeCoalescer::new(size(80));
        // Isolated resize goes out at once.
        assert_eq!(resizer.request(size(100), start), Some(size(100)));
        assert!(resizer.deadline().is_none());
        // Rapid drag steps within cooldown are coalesced to the latest size.
        assert_eq!(resizer.request(size(102), start + Duration::from_millis(20)), None);
        assert_eq!(resizer.request(size(105), start + Duration::from_millis(40)), None);
        assert_eq!(resizer.request(size(110), start + Duration::from_millis(60)), None);
        assert_eq!(resizer.take_due(start + Duration::from_millis(100)), None);
        assert_eq!(resizer.take_due(start + Duration::from_millis(140)), Some(size(110)));
        assert!(resizer.deadline().is_none());
        // Flushing before typing delivers the pending size immediately.
        assert_eq!(resizer.request(size(120), start + Duration::from_millis(160)), None);
        assert_eq!(resizer.flush(start + Duration::from_millis(170)), Some(size(120)));
        // Resizing back to what the server already has cancels a pending resize.
        assert_eq!(resizer.request(size(125), start + Duration::from_millis(180)), None);
        assert_eq!(resizer.request(size(120), start + Duration::from_millis(190)), None);
        assert!(resizer.deadline().is_none());
    }

    #[test]
    fn queued_input_and_resizes_coalesce_without_reordering_other_commands() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut queued = std::collections::VecDeque::new();
        tx.send(super::Command::Input(b"b".to_vec())).unwrap();
        tx.send(super::Command::Input(b"cd".to_vec())).unwrap();
        tx.send(super::Command::Close).unwrap();
        tx.send(super::Command::Input(b"e".to_vec())).unwrap();

        let mut bytes = b"a".to_vec();
        super::drain_queued_input(&mut bytes, &mut queued, &mut rx);
        assert_eq!(bytes, b"abcd");
        assert!(matches!(queued.pop_front(), Some(super::Command::Close)));
        assert!(matches!(rx.try_recv(), Ok(super::Command::Input(more)) if more == b"e"));

        let s = |cols| GridSize { cols, rows: 24, cell_width: 9, cell_height: 18 };
        tx.send(super::Command::Resize(s(90))).unwrap();
        tx.send(super::Command::Resize(s(100))).unwrap();
        tx.send(super::Command::Close).unwrap();
        let mut latest = s(80);
        super::drain_queued_resizes(&mut latest, &mut queued, &mut rx);
        assert_eq!(latest, s(100));
        assert!(matches!(queued.pop_front(), Some(super::Command::Close)));
    }
}
