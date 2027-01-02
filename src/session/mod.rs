//! Sessions: the backend half of a terminal tab.
//!
//! Speed rule: bytes are parsed into the terminal grid on the backend thread (PTY reader
//! thread for Local Sessions, tokio task for SSH Sessions), never on the UI thread. The UI
//! is told "something changed" at most once until it has rendered, so a flood of output
//! costs one repaint per frame, not one per chunk.

pub mod agent;
pub mod forward;
pub mod ftp;
pub mod host_cert;
pub(crate) mod ledbat;
pub mod latency;
pub mod local;
pub mod outdated;
mod pace;
pub(crate) mod password_prompt;
pub mod row_pool;
pub mod serial;
pub mod ssh;
mod sudo;
pub mod telnet;
pub mod wait_for;

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::event_loop::{EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Osc52};
use alacritty_terminal::term::test::TermSize;
use futures::channel::{mpsc, oneshot};

use crate::theme::TerminalPalette;
use zeroize::Zeroizing;

pub type SharedTerm = Arc<FairMutex<Term<EventProxy>>>;

/// The address and port a hop signed in to. A remembered user name or password is saved only
/// if the hop still leads there: the route can change while sign-in or the Vault waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedInAt {
    pub address: String,
    pub port: u16,
}

/// Messages from a backend to its tab.
pub enum SessionEvent {
    /// New output was parsed into the grid.
    Wakeup,
    Title(String),
    Status(Status),
    /// A hop's smoothed SSH round trip and whether its latest reply is overdue.
    Latency(latency::HopLatency),
    /// A Port Forward started, failed, or its connections changed.
    Forward(forward::ForwardStatus),
    Prompt(Prompt),
    /// Progress on the way to the Host: `index` is the hop (Jump Hosts first, the Host last).
    Hop { index: usize, step: HopStep },
    /// Signed in to hop `hop`, at `at`, with something typed in and ticked "Remember": save
    /// it for that hop's Host, if that is still where it leads.
    Remember { hop: usize, at: SignedInAt, what: Remembered },
    /// A program asked to put text on the clipboard (OSC 52).
    ClipboardStore(String),
    /// The text of the wait with this id (see `EventProxy::wait_for`) appeared in the output.
    Appeared(u64),
    /// The connection was lost rather than ended: the network or the server went away (see
    /// [`Lost`]). Sent just before the [`Status::Disconnected`] it explains, which may then be
    /// reconnected without asking the user.
    Lost,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Connected,
    /// The connection or shell ended. The tab keeps its Scrollback.
    Disconnected(String),
}

/// The [`Status::Disconnected`] reason when the user ended the Session themselves.
pub const CLOSED_BY_USER: &str = "Session closed.";
/// Why a Remote Desktop isn't connecting yet: its saved password is in the locked Vault, and
/// the user hasn't unlocked it or gone on without it. Nothing has failed.
pub const WAITING_FOR_VAULT: &str = "Waiting for the vault.";

/// How a [`Status::Disconnected`] reason ends when the user closed a sign-in question (user
/// name, password, key passphrase) instead of answering it.
pub const SIGN_IN_CANCELED: &str = "Sign-in canceled.";

/// How a [`Status::Disconnected`] reason begins when reaching a Host took too long.
pub const TIMED_OUT: &str = "Timed out connecting to ";
/// ... when the server stopped answering while signing in.
pub const TIMED_OUT_SIGNING_IN: &str = "Timed out signing in to ";
/// ... when the server didn't open the shell's channel.
pub const TIMED_OUT_OPENING_SHELL: &str = "Timed out opening the shell on ";

/// An error that means the network or the server went away: no answer in time, the connection
/// refused, reset or dropped. Nothing the user must answer or change, so connecting again later
/// may work by itself. Its text is the reason shown, as an `anyhow!` message's would be.
///
/// Errors are lost only when they say so (this type, or a transport error from the network or
/// russh, see [`is_lost`]): a failure Komando can't place, such as a refused sign-in, is not.
#[derive(Debug)]
pub struct Lost(pub String);

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Lost {}

/// Whether `err` means the connection was lost (see [`Lost`]) rather than refused, canceled or
/// ended on purpose.
pub fn is_lost(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        if cause.is::<Lost>() || cause.is::<std::io::Error>() || cause.is::<tokio::time::error::Elapsed>() {
            return true;
        }
        cause.downcast_ref::<russh::Error>().is_some_and(transport_lost)
    })
}

/// Whether a russh error means the connection, or the way to a Host behind a Jump Host, went
/// away: dropped, timed out, or a tunnel the Jump Host couldn't connect (the Host is down or
/// restarting). Protocol and sign-in errors don't.
pub(crate) fn transport_lost(err: &russh::Error) -> bool {
    matches!(
        err,
        russh::Error::Disconnect
            | russh::Error::HUP
            | russh::Error::ConnectionTimeout
            | russh::Error::KeepaliveTimeout
            | russh::Error::InactivityTimeout
            | russh::Error::SendError
            | russh::Error::RecvError
            | russh::Error::IO(_)
            | russh::Error::Elapsed(_)
            | russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)
    )
}

impl Status {
    /// The user stopped it: closed the Session, or a sign-in question unanswered. Not a
    /// failure, though it never connected.
    pub fn ended_by_user(&self) -> bool {
        matches!(self, Status::Disconnected(reason) if reason == CLOSED_BY_USER || reason.ends_with(SIGN_IN_CANCELED))
    }

    /// The connection ended because a Host didn't answer in time.
    pub fn timed_out(&self) -> bool {
        matches!(self, Status::Disconnected(reason)
            if [TIMED_OUT, TIMED_OUT_SIGNING_IN, TIMED_OUT_OPENING_SHELL].iter().any(|start| reason.starts_with(start)))
    }
}

/// Where one hop of a connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HopStep {
    /// Opening the network connection, or the tunnel through the previous hop.
    Reaching,
    CheckingKey,
    SigningIn,
    /// Signed in: the next hop goes through this one, or the shell opens.
    Done,
}

pub enum Prompt {
    /// First connection to this Host: trust its Host Key? `other_types` are the algorithms of
    /// keys already trusted for it: a key of a new type is not proof of the same server.
    /// `expected_cert` is true when a `@cert-authority` covers this host yet the server offered
    /// an unsigned plain key instead of a certificate.
    HostKey {
        fingerprint: String,
        algorithm: String,
        other_types: Vec<String>,
        expected_cert: bool,
        reply: oneshot::Sender<bool>,
    },
    /// The Host Key differs from the trusted one: replace the trusted key with this one?
    /// `previous` is the trusted key's fingerprint, when it can be read back. `openssh` says it
    /// was trusted in the user's OpenSSH known_hosts, which Komando leaves as it is.
    HostKeyChanged {
        fingerprint: String,
        previous: Option<String>,
        algorithm: String,
        openssh: bool,
        reply: oneshot::Sender<bool>,
    },
    /// The server supports nothing but algorithms no longer considered safe: connect with them,
    /// now and from then on? `algorithms` are those it offers of the kind it failed on.
    Outdated { algorithms: Vec<String>, reply: oneshot::Sender<bool> },
    /// An FTPS server's certificate is neither vouched for by an authority nor the one
    /// trusted for it: trust this one? `previous` is the trusted one's fingerprint, when the
    /// server presented another before.
    Certificate { fingerprint: String, previous: Option<String>, reply: oneshot::Sender<bool> },
    /// Ask for text (user name) or a secret (password, key passphrase). `None` cancels.
    /// `remember` shows a "Remember for this host" checkbox, ticked or not; `None` hides it.
    Input {
        label: String,
        secret: bool,
        remember: Option<bool>,
        error: Option<String>,
        reply: oneshot::Sender<Option<Answer>>,
    },
}

/// What was typed into an Input prompt, and whether to remember it for the Host. The value
/// may be a password, so it is wiped from memory once dropped.
pub struct Answer {
    pub value: Zeroizing<String>,
    pub remember: bool,
}

/// A typed-in sign-in detail to save for a Host.
#[derive(Clone)]
pub enum Remembered {
    User(String),
    Password(Zeroizing<String>),
}

/// Where keyboard input for a Session goes.
#[derive(Clone)]
pub enum InputSink {
    Local(EventLoopSender),
    Ssh(tokio::sync::mpsc::UnboundedSender<ssh::Command>),
    Serial(std::sync::mpsc::Sender<serial::Command>),
    Telnet(tokio::sync::mpsc::UnboundedSender<telnet::Command>),
    /// An FTP Session: nothing is typed into it, its Files browser is its use.
    Ftp(tokio::sync::mpsc::UnboundedSender<ftp::Command>),
}

impl InputSink {
    pub fn write(&self, bytes: Vec<u8>) {
        match self {
            InputSink::Local(sender) => {
                let _ = sender.send(Msg::Input(Cow::Owned(bytes)));
            }
            InputSink::Ssh(sender) => {
                let _ = sender.send(ssh::Command::Input(bytes));
            }
            InputSink::Serial(sender) => {
                let _ = sender.send(serial::Command::Input(bytes));
            }
            InputSink::Telnet(sender) => {
                let _ = sender.send(telnet::Command::Input(bytes));
            }
            InputSink::Ftp(_) => {}
        }
    }

    pub fn resize(&self, size: GridSize) {
        match self {
            InputSink::Local(sender) => {
                let _ = sender.send(Msg::Resize(size.window_size()));
            }
            InputSink::Ssh(sender) => {
                let _ = sender.send(ssh::Command::Resize(size));
            }
            InputSink::Telnet(sender) => {
                let _ = sender.send(telnet::Command::Resize(size));
            }
            // A serial line has no window size, an FTP Session no terminal.
            InputSink::Serial(_) | InputSink::Ftp(_) => {}
        }
    }

    /// Send what the terminal answers a program. To a server over SSH or Telnet, answers that
    /// wait there go as one, up to [`MAX_REPLIES`]: output can ask much faster than anything
    /// takes the answers, and would fill the memory with them.
    fn reply(&self, text: String, waiting: &Replies) {
        if matches!(self, InputSink::Ssh(_) | InputSink::Telnet(_)) {
            let mut replies = waiting.lock().unwrap();
            let first = replies.is_empty();
            if replies.len() + text.len() <= MAX_REPLIES {
                replies.extend_from_slice(text.as_bytes());
            }
            if !first {
                return;
            }
        }
        match self {
            InputSink::Ssh(sender) => {
                let _ = sender.send(ssh::Command::Replies(waiting.clone()));
            }
            InputSink::Telnet(sender) => {
                let _ = sender.send(telnet::Command::Replies(waiting.clone()));
            }
            InputSink::Local(_) | InputSink::Serial(_) | InputSink::Ftp(_) => self.write(text.into_bytes()),
        }
    }

    /// Ask an SSH Session for an SFTP channel on its connection, or an FTP Session for its
    /// server. `None` for other Sessions and for a Session whose connection has already ended.
    pub fn open_sftp(&self) -> Option<oneshot::Receiver<anyhow::Result<crate::sftp::Remote>>> {
        match self {
            InputSink::Local(_) | InputSink::Serial(_) | InputSink::Telnet(_) => None,
            InputSink::Ftp(sender) => {
                let (reply, answer) = oneshot::channel();
                sender.send(ftp::Command::OpenFiles(reply)).ok()?;
                Some(answer)
            }
            InputSink::Ssh(sender) => {
                let (reply, answer) = oneshot::channel();
                sender.send(ssh::Command::OpenSftp(reply)).ok()?;
                Some(answer)
            }
        }
    }

    /// Ask an SSH Session for a tunnel to `port` on its Host. `None` for Local Sessions and
    /// for a Session whose connection has already ended.
    pub fn open_tunnel(&self, port: u16) -> Option<oneshot::Receiver<anyhow::Result<crate::desktop::Stream>>> {
        match self {
            InputSink::Local(_) | InputSink::Serial(_) | InputSink::Telnet(_) | InputSink::Ftp(_) => None,
            InputSink::Ssh(sender) => {
                let (reply, answer) = oneshot::channel();
                sender.send(ssh::Command::OpenTunnel { port, reply }).ok()?;
                Some(answer)
            }
        }
    }

    /// End it for a new connection in the same terminal. An SSH Session ends without saying
    /// it disconnected, which would only flash up before the new one replaced it.
    pub fn replace(&self) {
        match self {
            InputSink::Local(sender) => {
                let _ = sender.send(Msg::Shutdown);
            }
            InputSink::Ssh(sender) => {
                let _ = sender.send(ssh::Command::Replace);
            }
            InputSink::Serial(sender) => {
                let _ = sender.send(serial::Command::Replace);
            }
            InputSink::Telnet(sender) => {
                let _ = sender.send(telnet::Command::Replace);
            }
            InputSink::Ftp(sender) => {
                let _ = sender.send(ftp::Command::Replace);
            }
        }
    }

    pub fn close(&self) {
        match self {
            InputSink::Local(sender) => {
                let _ = sender.send(Msg::Shutdown);
            }
            InputSink::Ssh(sender) => {
                let _ = sender.send(ssh::Command::Close);
            }
            InputSink::Serial(sender) => {
                let _ = sender.send(serial::Command::Close);
            }
            InputSink::Telnet(sender) => {
                let _ = sender.send(telnet::Command::Close);
            }
            InputSink::Ftp(sender) => {
                let _ = sender.send(ftp::Command::Close);
            }
        }
    }

    /// Send a break on a Serial Session's line, or a Telnet Session's BRK. Nothing for other
    /// Sessions.
    pub fn send_break(&self) {
        match self {
            InputSink::Serial(sender) => {
                let _ = sender.send(serial::Command::Break);
            }
            InputSink::Telnet(sender) => {
                let _ = sender.send(telnet::Command::Break);
            }
            InputSink::Local(_) | InputSink::Ssh(_) | InputSink::Ftp(_) => {}
        }
    }

    /// New settings for a Serial Session's port, applied while it stays open.
    pub fn configure_serial(&self, config: crate::serial::SerialConfig) {
        if let InputSink::Serial(sender) = self {
            let _ = sender.send(serial::Command::Configure(config));
        }
    }
}

/// What the terminal answered programs and the Session hasn't taken yet.
pub type Replies = Arc<Mutex<Vec<u8>>>;

/// The most answers kept for a Session that isn't taking them. Programs ask a few things at a
/// time; only output made to ask without end gets here, and answers past it are dropped.
const MAX_REPLIES: usize = 64 * 1024;

/// The answers waiting in `replies`, which is empty for the next ones then.
fn take_replies(replies: &Replies) -> Vec<u8> {
    std::mem::take(&mut *replies.lock().unwrap())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl GridSize {
    pub fn window_size(self) -> alacritty_terminal::event::WindowSize {
        alacritty_terminal::event::WindowSize {
            num_lines: self.rows,
            num_cols: self.cols,
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }

    /// The text area in pixels, for programs that size images or layouts by it.
    pub fn pixel_width(self) -> u32 {
        self.cols as u32 * self.cell_width as u32
    }

    pub fn pixel_height(self) -> u32 {
        self.rows as u32 * self.cell_height as u32
    }

    pub fn term_size(self) -> TermSize {
        TermSize::new(self.cols as usize, self.rows as usize)
    }
}

/// Receives events from the terminal parser. Clones share the same flag and channels.
#[derive(Clone)]
pub struct EventProxy {
    tx: mpsc::UnboundedSender<SessionEvent>,
    dirty: Arc<AtomicBool>,
    /// Replies the terminal must send back to the program (e.g. cursor position reports).
    responder: Arc<Mutex<Option<(InputSink, Replies)>>>,
    /// What programs may ask about (colors, window size), kept current by the view.
    ///
    /// Queries are answered here, on the parser's thread and in order with the other
    /// replies: programs such as neovim send a color query followed by a device-attributes
    /// query, and take the second answer arriving first as "not supported".
    reports: Arc<Mutex<Reports>>,
    /// Connection log lines on screen and not yet erased (see `ssh::ConnectLog`), over every
    /// attempt in this terminal: signing in erases the lines of earlier attempts that failed too.
    connect_log: Arc<std::sync::atomic::AtomicUsize>,
    /// How the last open shell in this terminal ended, kept until a later attempt signs in
    /// and records it with the reconnect (see `ssh::ConnectLog::ended`).
    connect_ended: Arc<Mutex<Option<ssh::Ended>>>,
    /// The log tag of the shell open in this terminal, while one is: a reconnect that replaces
    /// it says it ended (see `ssh::ConnectLog::replaced`).
    connect_open: Arc<Mutex<Option<&'static str>>>,
    /// The tag of the connection log a backend writes in this terminal ("SSH", "Telnet", …),
    /// once one has: what the terminal itself says about the connection is tagged the same.
    connect_tag: Arc<Mutex<Option<&'static str>>>,
    /// The text a Startup Command waits for, watched in the output as it arrives.
    wait: Arc<Mutex<Option<wait_for::WaitFor>>>,
    /// Whether `wait` holds one, so output is only looked at while something waits.
    waiting: Arc<AtomicBool>,
    /// Window activation, independent of terminal focus (e.g. while browsing files).
    window_active: tokio::sync::watch::Sender<bool>,
    /// The connection attempt in this terminal that is current: a closed or replaced one may
    /// still be signing in, and what it says from then on is not heard.
    attempts: Arc<AtomicU64>,
    /// The attempt this proxy speaks for (see [`EventProxy::attempt`]); 0 for the terminal
    /// itself, which is always heard.
    attempt: u64,
    /// A local shell's exit was told with its code: the terminal's own end (`Event::Exit`,
    /// which follows) says nothing more.
    child_exited: Arc<AtomicBool>,
}

#[derive(Default)]
struct Reports {
    palette: Option<TerminalPalette>,
    size: Option<GridSize>,
}

impl EventProxy {
    pub fn new(tx: mpsc::UnboundedSender<SessionEvent>) -> Self {
        Self {
            tx,
            dirty: Arc::new(AtomicBool::new(false)),
            responder: Arc::new(Default::default()),
            reports: Arc::new(Mutex::new(Reports::default())),
            connect_log: Arc::default(),
            connect_ended: Arc::default(),
            connect_open: Arc::default(),
            connect_tag: Arc::default(),
            wait: Arc::default(),
            waiting: Arc::default(),
            window_active: tokio::sync::watch::channel(false).0,
            attempts: Arc::default(),
            attempt: 0,
            child_exited: Arc::default(),
        }
    }

    /// A proxy for a new connection attempt in this terminal, which ends the earlier one's.
    pub fn attempt(&self) -> EventProxy {
        let attempt = self.attempts.fetch_add(1, Ordering::AcqRel) + 1;
        EventProxy { attempt, ..self.clone() }
    }

    /// The connection attempt in this terminal was closed or replaced: nothing it still sends
    /// is heard.
    pub fn end_attempt(&self) {
        self.attempts.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether this proxy's attempt is still the terminal's (always, for the terminal's own).
    pub fn is_current(&self) -> bool {
        self.attempt == 0 || self.attempts.load(Ordering::Acquire) == self.attempt
    }

    pub fn set_window_active(&self, active: bool) {
        self.window_active.send_if_modified(|current| std::mem::replace(current, active) != active);
    }

    pub(crate) fn window_activity(&self) -> tokio::sync::watch::Receiver<bool> {
        self.window_active.subscribe()
    }

    /// Watch the output for this text from now on, replacing any earlier wait (`None`: stop
    /// watching). `SessionEvent::Appeared` with its id says when it appears.
    pub fn wait_for(&self, wait: Option<wait_for::WaitFor>) {
        let mut slot = self.wait.lock().unwrap();
        self.waiting.store(wait.is_some(), Ordering::Release);
        *slot = wait;
    }

    /// Whether a Startup Command is currently waiting for output.
    pub(crate) fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
    }

    /// Output arrived from the program: look for the awaited text in it.
    pub(crate) fn watch_output(&self, bytes: &[u8]) {
        if !self.is_waiting() || !self.is_current() {
            return;
        }
        let mut slot = self.wait.lock().unwrap();
        // Re-check under the lock so late output from a replaced connection cannot match or
        // clear the new connection's Startup Command wait.
        if !self.is_current() {
            return;
        }
        if let Some(wait) = slot.as_mut()
            && wait.feed(bytes)
        {
            let id = wait.id();
            *slot = None;
            self.waiting.store(false, Ordering::Release);
            self.send(SessionEvent::Appeared(id));
        }
    }

    pub fn set_responder(&self, sink: InputSink) {
        *self.responder.lock().unwrap() = Some((sink, Replies::default()));
    }

    /// The colors OSC 4/10/11/12 queries are answered with.
    pub fn set_palette(&self, palette: &TerminalPalette) {
        let mut reports = self.reports.lock().unwrap();
        if reports.palette.as_ref() != Some(palette) {
            reports.palette = Some(palette.clone());
        }
    }

    /// The size window-size queries (CSI 14 t) are answered with.
    pub fn set_size(&self, size: GridSize) {
        self.reports.lock().unwrap().size = Some(size);
    }

    /// The last size the view laid the grid out at, if it has been laid out.
    pub fn size(&self) -> Option<GridSize> {
        self.reports.lock().unwrap().size
    }

    /// Called by the UI once it has picked up a Wakeup, re-arming the next one.
    pub fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Release);
    }

    /// Whether output arrived since the UI last cleared the dirty flag on Wakeup.
    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    pub fn send(&self, event: SessionEvent) {
        self.queue(event);
    }

    /// Queue `event` for the UI; `false` if it was dropped.
    fn queue(&self, event: SessionEvent) -> bool {
        // A closed or replaced attempt's status, questions and the like would be taken for
        // the current one's. A question dropped unanswered reads as canceled.
        if !self.is_current() {
            return false;
        }
        self.tx.unbounded_send(event).is_ok()
    }

    fn reply(&self, text: String) {
        let responder = self.responder.lock().unwrap().clone();
        if let Some((sink, waiting)) = responder {
            sink.reply(text, &waiting);
        }
    }
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => {
                // Only a Wakeup that was queued arms the flag: one from a superseded attempt is
                // dropped, and had it set the flag, the current attempt's would never be sent.
                // Check with an Acquire load first so bursts while the UI hasn't painted yet avoid
                // dirtying the cache line with an atomic swap on every batch.
                if !self.dirty.load(Ordering::Acquire)
                    && self.is_current()
                    && !self.dirty.swap(true, Ordering::AcqRel)
                    && !self.queue(SessionEvent::Wakeup)
                {
                    self.dirty.store(false, Ordering::Release);
                }
            }
            Event::Title(title) => self.send(SessionEvent::Title(title)),
            Event::ResetTitle => self.send(SessionEvent::Title(String::new())),
            Event::CursorBlinkingChange => self.send_event(Event::Wakeup),
            Event::PtyWrite(text) => self.reply(text),
            Event::ColorRequest(index, format) => {
                let color = self.reports.lock().unwrap().palette.as_ref().map(|p| p.color_at(index));
                if let Some(color) = color {
                    self.reply(format(color));
                }
            }
            Event::TextAreaSizeRequest(format) => {
                let size = self.reports.lock().unwrap().size;
                if let Some(size) = size {
                    self.reply(format(size.window_size()));
                }
            }
            Event::ClipboardStore(_, text) => self.send(SessionEvent::ClipboardStore(text)),
            Event::ChildExit(status) => {
                let reason = match status.code() {
                    Some(0) | None => "The shell exited.".to_string(),
                    Some(code) => format!("The shell exited with code {code}."),
                };
                self.child_exited.store(true, Ordering::Relaxed);
                self.send(SessionEvent::Status(Status::Disconnected(reason)));
            }
            // After ChildExit, which told the code, it says nothing more (it goes to `_`).
            Event::Exit if !self.child_exited.swap(false, Ordering::Relaxed) => {
                self.send(SessionEvent::Status(Status::Disconnected("The shell exited.".into())));
            }
            // Reading the clipboard (OSC 52 query) is never allowed: any program, including
            // one on a remote host, could read what was copied. The terminal is configured
            // not to ask (see `new_term`).
            _ => {}
        }
    }
}

pub fn new_term(size: GridSize, scrollback_lines: usize, proxy: EventProxy) -> SharedTerm {
    let config = terminal_config(scrollback_lines);
    let mut term = Term::new(config, &size.term_size(), proxy);
    if scrollback_lines > 0 {
        // New Scrollback rows are built ahead, off the parser's thread, while it fills.
        term.grid_mut().set_row_source(Some(Arc::new(row_pool::RowPool::default())));
    }
    Arc::new(FairMutex::new(term))
}

pub(crate) fn terminal_config(scrollback_lines: usize) -> TermConfig {
    TermConfig {
        scrolling_history: scrollback_lines,
        default_cursor_style: alacritty_terminal::vte::ansi::CursorStyle {
            shape: alacritty_terminal::vte::ansi::CursorShape::Beam,
            blinking: true,
        },
        // Programs may copy to the clipboard (OSC 52) but never read it.
        osc52: Osc52::OnlyCopy,
        ..TermConfig::default()
    }
}

/// Drop the Scrollback when it holds nothing but blank lines, so there is no empty space to
/// scroll up into (and no minimap) before real output scrolls off. Such lines come from a shell
/// repainting after a resize: Windows' pseudo-console scrolls blank rows up when it does.
/// Only looked at while the Scrollback is at most a screen tall, which keeps it cheap. Returns
/// whether it dropped anything.
pub fn drop_blank_scrollback<T>(term: &mut Term<T>) -> bool {
    let grid = term.grid();
    let history = grid.history_size();
    if history == 0 || history > grid.screen_lines() {
        return false;
    }
    let cols = grid.columns();
    let blank = (1..=history as i32).all(|row| {
        let line = &grid[Line(-row)];
        (0..cols).all(|col| matches!(line[Column(col)].c, ' ' | '\t'))
    });
    if blank {
        term.grid_mut().clear_history();
    }
    blank
}

/// The smallest Scrollback [`trim_scrollback`] is worth it for. Smaller ones take little memory
/// (4,096 rows of 177 columns are 17 MB), and their rows are recycled without the row pool, on
/// the parser's thread, which would have to store a trimmed row's cells in full again.
pub const TRIM_MIN_SCROLLBACK: usize = 4_096;

/// Trim the rows that scrolled into the Scrollback since the last pass: each is kept as the bytes
/// that would print it or, where they can't stand in for it, as its cells up to the blank end of
/// its line (see `Grid::trim_history` in the patched alacritty_terminal). A full Scrollback of
/// 100,000 log lines of 177 columns, written as cells, took 412 MiB, and 13 MiB trimmed.
///
/// For when output has paused: trimming costs about as much as parsing the lines did, too
/// much to do while parsing them. Works through the rows a stretch at a time, so the parser and
/// the UI never wait long for the terminal (see `compact_rows_until`), and stops when
/// `canceled` or once it went through as many rows as there were at the start, so output that
/// arrives as fast can't keep it going. Returns how many rows are left for the next time.
pub fn trim_scrollback<T>(term: &FairMutex<Term<T>>, canceled: &AtomicBool) -> usize {
    // About a millisecond.
    const STRETCH: usize = 512;
    let pending = term.lock().grid().untrimmed_history();
    let mut left = pending;
    for _ in 0..pending.div_ceil(STRETCH) {
        if canceled.load(Ordering::Relaxed) {
            return left;
        }
        left = term.lock().grid_mut().trim_history(STRETCH);
    }
    // The rows' full-width allocations are free now.
    if pending > 0 && left == 0 {
        crate::memory::release_soon();
    }
    left
}

/// Give back the memory the rows don't need once the width has settled after a resize.
///
/// Scrollback rows store their cells only up to the blank end of their line once trimmed (see
/// [`trim_scrollback`]). Resizing undoes some of that: rewrapping stores the rows it joins or
/// splits in full, and alacritty keeps a row's allocation when the terminal gets narrower. This
/// trims the Scrollback's rows again and fits every other row's allocation to the cells it
/// stores.
///
/// Works through the rows a stretch at a time, so the parser and the UI never wait long for the
/// terminal. Stops when the width changes again: the resize that changed it starts another pass.
pub fn compact_rows<T>(term: &FairMutex<Term<T>>, cols: usize) {
    compact_rows_until(term, cols, &AtomicBool::new(false));
}

pub(crate) fn compact_rows_until<T>(term: &FairMutex<Term<T>>, cols: usize, canceled: &AtomicBool) {
    const STRETCH: usize = 2048;
    // Rows done, counted from the oldest. Output that arrives in between shifts the rows a
    // little; a row missed that way stays as big as it was, which is harmless.
    let mut done = 0;
    loop {
        let mut term = term.lock();
        let grid = term.grid_mut();
        let total = grid.total_lines();
        if canceled.load(Ordering::Relaxed) || grid.columns() != cols {
            return;
        }
        if done >= total {
            // The rows' old allocations, from before the resize and from here, are free now.
            drop(term);
            crate::memory::release_soon();
            return;
        }
        let top = -(grid.history_size() as i32);
        let end = (done + STRETCH).min(total);
        // Rows on the screen are written to, which stores their cells in full again. So are rows
        // recycled from a small Scrollback (see `TRIM_MIN_SCROLLBACK`).
        let trim = grid.history_limit() >= TRIM_MIN_SCROLLBACK;
        for i in done..end {
            let line = Line(top + i as i32);
            grid.compact_row(line, trim && line.0 < 0);
        }
        drop(term);
        done = end;
        // No `yield_now` here: `FairMutex::lock` already queues behind a thread waiting for the
        // terminal (it holds the mutex's `next` lock while it waits), so the parser and the UI
        // get in between two stretches. A yield added nothing, and on macOS it is costly:
        // `sched_yield` lowers the thread's priority until something else has run, up to a
        // scheduler quantum (10 ms) while every core is busy. This pass yielded even after its
        // last stretch, once per resize: 500 resizes of a small terminal took over 5 s on a
        // loaded Mac (`fuzz_terminal_output` on macOS CI).
    }
}

/// Resize the terminal.
///
/// Getting wider costs no memory up front: the cells a row gains are blank, and a row doesn't
/// store those until something is written to them (see `Row::grow` in the patched
/// alacritty_terminal). `compact_rows` trims what rewrapping leaves stored in full.
pub fn resize<T: EventListener>(term: &mut Term<T>, size: GridSize) {
    term.resize(size.term_size());
}

/// The whole Scrollback plus screen as plain text: colors dropped, trailing blanks trimmed,
/// Windows line endings. The same as [`tidy_export`] of the terminal's own `bounds_to_string`,
/// built in one pass into one buffer, several times faster: the terminal is locked meanwhile,
/// and a full Scrollback of 100,000 lines took 60 ms the other way. Each row's cells are read
/// once: a tab, which only the terminal can lay out, is noticed while copying and the row is
/// copied again its way.
pub fn scrollback_text<T>(term: &Term<T>) -> String {
    use alacritty_terminal::term::cell::{Flags, LineLength};

    let grid = term.grid();
    // About a log line per row, so a full Scrollback rarely grows the buffer (and copies it).
    let mut out = String::with_capacity((grid.history_size() + grid.screen_lines()) * 80);
    // Where the line being written starts, and where the text ends without blank lines after.
    let (mut line_start, mut content_end) = (0, 0);
    // The cells of lines the terminal keeps as bytes are made here, not kept in the grid.
    let mut scratch = Default::default();
    for line in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
        // Lines kept as raw bytes don't need to be decoded into cells just to extract plain text.
        if let Some(wraps) = term.append_raw_text(Line(line), &mut out) {
            if !wraps {
                end_line(&mut out, &mut line_start, &mut content_end);
            }
            continue;
        }
        let row = grid.read_row(Line(line), &mut scratch);
        let len = row.line_length().0;
        // The text ends before the cells a row doesn't store, which are blank.
        let cells = &row.cells()[..len];
        let row_start = out.len();
        let mut tab = false;
        for cell in cells {
            if cell.c == '\t' {
                tab = true;
                break;
            }
            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                out.push(cell.c);
                if let Some(zerowidth) = cell.zerowidth() {
                    out.extend(zerowidth);
                }
            }
        }
        if tab {
            // A tab skips the cells up to the next tab stop, and only the terminal knows those.
            // A wide character that wrapped onto the next row is written with that row: stop
            // before its spacer here, or the terminal adds it to this row too.
            out.truncate(row_start);
            let last = grid.last_column();
            let wraps_wide = row[last].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
            let end_column = if wraps_wide { Column(last.0 - 1) } else { last };
            let (start, end) = (Point::new(Line(line), Column(0)), Point::new(Line(line), end_column));
            out.push_str(term.bounds_to_string(start, end).trim_end_matches('\n'));
        }
        // A row that wraps goes on in the next one.
        if len == 0 || !cells[len - 1].flags.contains(Flags::WRAPLINE) {
            end_line(&mut out, &mut line_start, &mut content_end);
        }
    }
    if line_start < out.len() {
        end_line(&mut out, &mut line_start, &mut content_end);
    }
    out.truncate(content_end);
    out
}

/// Trim the line from `line_start` and end it.
fn end_line(out: &mut String, line_start: &mut usize, content_end: &mut usize) {
    let kept = out[*line_start..].trim_end().len();
    out.truncate(*line_start + kept);
    out.push_str("\r\n");
    *line_start = out.len();
    if kept > 0 {
        *content_end = out.len();
    }
}

/// Trim trailing spaces on each line and trailing empty lines, and use Windows line endings.
pub fn tidy_export(raw: &str) -> String {
    let mut lines: Vec<&str> = raw.lines().map(|l| l.trim_end()).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\r\n");
    if !out.is_empty() {
        out.push_str("\r\n");
    }
    out
}

/// Run `work` (a write that the other side may hold up for as long as it likes), listening
/// for the Session to be closed or replaced meanwhile: then it stops, rather than keep a
/// closed tab's connection open. Other commands that arrive meanwhile wait in `queued`, in
/// order. `Err` holds the command that ended it, or `None` if the commands' sender went away.
pub(crate) async fn unless_ended<T, C>(
    work: impl std::future::Future<Output = T>,
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<C>,
    queued: &mut std::collections::VecDeque<C>,
    ends: impl Fn(&C) -> bool,
) -> Result<T, Option<C>> {
    // Coalescing can pull a Close/Replace command into `queued` just before a write starts.
    if let Some(pos) = queued.iter().position(&ends) {
        return Err(queued.remove(pos));
    }
    let mut work = std::pin::pin!(work);
    loop {
        tokio::select! {
            biased;
            done = &mut work => return Ok(done),
            command = commands.recv() => match command {
                Some(command) if !ends(&command) => queued.push_back(command),
                command => return Err(command),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    /// Only errors that say the network or the server went away are retried by themselves:
    /// anything the user must answer or change is not.
    #[test]
    fn lost_connections_are_told_from_refusals() {
        use super::{Lost, is_lost};
        use anyhow::anyhow;
        let lost = [
            anyhow::Error::new(Lost("Timed out connecting to 10.0.0.1:22".into())),
            anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)),
            anyhow::Error::new(russh::Error::KeepaliveTimeout),
            anyhow::Error::new(russh::Error::Disconnect),
            anyhow::Error::new(russh::Error::IO(std::io::Error::from(std::io::ErrorKind::ConnectionReset))),
            anyhow::Error::new(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)),
            // Said in other words on the way up, it is still lost.
            anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut)).context("Couldn't reach web01"),
        ];
        for err in &lost {
            assert!(is_lost(err), "{err:#}");
        }
        let not_lost = [
            anyhow!(SIGN_IN_CANCELED),
            anyhow!("Permission denied for ana@web01."),
            anyhow!("The host key of web01 has changed. Connection blocked: this can mean someone is intercepting the connection."),
            anyhow::Error::new(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::AdministrativelyProhibited)),
            anyhow::Error::new(russh::Error::NoAuthMethod),
            anyhow::Error::new(russh::Error::UnknownKey),
        ];
        for err in &not_lost {
            assert!(!is_lost(err), "{err:#}");
        }
        assert_eq!(format!("{:#}", lost[0]), "Timed out connecting to 10.0.0.1:22", "its text is the reason shown");
    }

    /// A closed or replaced connection attempt may still be signing in: what it says (its
    /// end, its questions) mustn't reach the terminal, which belongs to the next attempt now.
    #[test]
    fn a_superseded_attempt_is_not_heard() {
        use super::{EventProxy, SessionEvent, Status};
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let terminal = EventProxy::new(tx);
        let first = terminal.attempt();
        first.send(SessionEvent::Status(Status::Connecting));
        let second = terminal.attempt();
        first.send(SessionEvent::Status(Status::Disconnected("old".into())));
        second.send(SessionEvent::Status(Status::Connected));
        terminal.end_attempt();
        second.send(SessionEvent::Status(Status::Disconnected("closed".into())));
        terminal.send(SessionEvent::Wakeup);
        let mut heard = vec![];
        while let Ok(event) = rx.try_recv() {
            heard.push(match event {
                SessionEvent::Status(status) => format!("{status:?}"),
                SessionEvent::Wakeup => "wakeup".into(),
                _ => "other".into(),
            });
        }
        assert_eq!(heard, ["Connecting", "Connected", "wakeup"], "the terminal itself is always heard");
        assert!(!first.is_current() && !second.is_current() && terminal.is_current());
    }

    /// A local shell's exit code isn't overwritten by the terminal's own end, which follows.
    #[test]
    fn a_shell_exit_is_told_once_with_its_code() {
        use alacritty_terminal::event::{Event, EventListener};
        use super::{EventProxy, SessionEvent, Status};
        let exit = |code: i32| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code << 8)
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code as u32)
            }
        };
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        proxy.attempt().send_event(Event::ChildExit(exit(3)));
        proxy.send_event(Event::Exit);
        // Without a ChildExit (no status known), the end says it.
        proxy.send_event(Event::Exit);
        let mut heard = vec![];
        while let Ok(SessionEvent::Status(Status::Disconnected(reason))) = rx.try_recv() {
            heard.push(reason);
        }
        assert_eq!(heard, ["The shell exited with code 3.", "The shell exited."]);
    }

    #[test]
    fn only_a_connection_that_ran_out_of_time_counts_as_timed_out() {
        use super::{Status, TIMED_OUT, TIMED_OUT_OPENING_SHELL, TIMED_OUT_SIGNING_IN};
        assert!(Status::Disconnected(format!("{TIMED_OUT}example.com:22")).timed_out());
        assert!(Status::Disconnected(format!("{TIMED_OUT_SIGNING_IN}example.com:22")).timed_out());
        assert!(Status::Disconnected(format!("{TIMED_OUT_OPENING_SHELL}example.com:22")).timed_out());
        assert!(!Status::Disconnected("Connection refused (os error 111)".into()).timed_out());
        assert!(!Status::Disconnected(String::new()).timed_out());
        assert!(Status::Disconnected(CLOSED_BY_USER.into()).ended_by_user());
        assert!(Status::Disconnected(format!("Couldn't sign in to web01: {SIGN_IN_CANCELED}")).ended_by_user());
        assert!(!Status::Disconnected("Permission denied for ana@web01.".into()).ended_by_user());
        assert!(!Status::Connecting.timed_out());
    }

    #[test]
    fn cursor_defaults_blink_as_a_line_and_respect_program_requests() {
        use alacritty_terminal::vte::ansi::{CursorShape, Processor};
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let term = super::new_term(super::GridSize { cols: 20, rows: 3, cell_width: 8, cell_height: 16 }, 100, super::EventProxy::new(tx));
        let mut term = term.lock();
        assert_eq!(term.cursor_style().shape, CursorShape::Beam);
        assert!(term.cursor_style().blinking);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *term, b"\x1b[2 q");
        assert_eq!(term.cursor_style().shape, CursorShape::Block);
        assert!(!term.cursor_style().blinking);
        parser.advance(&mut *term, b"\x1bc");
        assert_eq!(term.cursor_style().shape, CursorShape::Beam);
        assert!(term.cursor_style().blinking);
    }

    use super::*;
    use alacritty_terminal::vte::ansi::Processor;

    /// Security regression: a server that opens an OSC and never ends it must not grow the
    /// client's memory without bound (vendor/vte caps the buffer), and an OSC 52 copy or title
    /// past the cap is dropped rather than delivered cut short. The next OSC still works.
    #[test]
    fn an_endless_osc_is_dropped_and_later_ones_still_work() {
        let (tx, mut rx) = mpsc::unbounded();
        let term = new_term(GridSize { cols: 20, rows: 3, cell_width: 8, cell_height: 16 }, 100, EventProxy::new(tx));
        let mut parser: Processor = Processor::new();
        let mut t = term.lock();
        parser.advance(&mut *t, b"\x1b]52;c;");
        let chunk = vec![b'A'; 1 << 20];
        for _ in 0..(alacritty_terminal::vte::MAX_OSC_RAW_STD >> 20) + 4 {
            parser.advance(&mut *t, &chunk);
        }
        parser.advance(&mut *t, b"\x07\x1b]0;after\x07");
        drop(t);
        let mut stored = 0;
        let mut titles = vec![];
        while let Ok(event) = rx.try_recv() {
            match event {
                SessionEvent::ClipboardStore(_) => stored += 1,
                SessionEvent::Title(title) => titles.push(title),
                _ => {}
            }
        }
        assert_eq!(stored, 0, "an oversized OSC 52 copy must not reach the clipboard");
        assert_eq!(titles, ["after"]);
    }

    /// Security regression: output that asks the terminal something over and over (a file of
    /// `ESC [ c`) queued every answer, many times the output's size, until the memory was full.
    #[test]
    fn answers_nobody_takes_do_not_pile_up() {
        let (tx, _rx) = mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 20, rows: 3, cell_width: 8, cell_height: 16 }, 100, proxy.clone());
        let mut parser: Processor = Processor::new();
        let (ssh, mut asked) = tokio::sync::mpsc::unbounded_channel();
        proxy.set_responder(InputSink::Ssh(ssh));
        let mut ask = |times| parser.advance(&mut *term.lock(), &b"\x1b[c".repeat(times));
        ask(100_000);
        let Ok(ssh::Command::Replies(replies)) = asked.try_recv() else { panic!("no answer") };
        assert!(asked.try_recv().is_err(), "one command for all of them");
        let answers = take_replies(&replies);
        assert!(answers.starts_with(b"\x1b[?6c\x1b[?6c") && answers.len() <= MAX_REPLIES, "{} bytes", answers.len());
        // Once taken, the next question is answered again.
        ask(1);
        assert!(matches!(asked.try_recv(), Ok(ssh::Command::Replies(replies)) if take_replies(&replies) == b"\x1b[?6c"));
        // Left behind by a connection that ended, answers don't keep the next one's from it.
        ask(1);
        let (next, mut asked) = tokio::sync::mpsc::unbounded_channel();
        proxy.set_responder(InputSink::Telnet(next));
        ask(1);
        assert!(matches!(asked.try_recv(), Ok(telnet::Command::Replies(replies)) if take_replies(&replies) == b"\x1b[?6c"));
    }

    /// Security regression: one long title pushed onto the title stack again and again would
    /// keep a copy each time (vendor/alacritty_terminal cuts titles short).
    #[test]
    fn a_long_title_is_cut_short_and_its_copies_stay_small() {
        let (tx, mut rx) = mpsc::unbounded();
        let term = new_term(GridSize { cols: 20, rows: 3, cell_width: 8, cell_height: 16 }, 100, EventProxy::new(tx));
        let mut parser: Processor = Processor::new();
        let mut t = term.lock();
        let title = "é".repeat(1 << 20);
        parser.advance(&mut *t, format!("\x1b]0;{title}\x07").as_bytes());
        for _ in 0..4096 {
            parser.advance(&mut *t, b"\x1b[22t");
        }
        drop(t);
        let mut titles = vec![];
        while let Ok(event) = rx.try_recv() {
            if let SessionEvent::Title(title) = event {
                titles.push(title);
            }
        }
        assert_eq!(titles.len(), 1);
        assert_eq!(titles[0].chars().count(), 1024);
        assert!(titles[0].chars().all(|c| c == 'é'));
    }

    #[test]
    fn export_trims_and_uses_crlf() {
        assert_eq!(tidy_export("a  \nb\n\n\n"), "a\r\nb\r\n");
        assert_eq!(tidy_export("\n\n"), "");
    }

    /// Every row, oldest first, cell by cell (characters, colors, flags such as wrapping).
    fn rows<T>(term: &Term<T>) -> Vec<Vec<alacritty_terminal::term::cell::Cell>> {
        let grid = term.grid();
        let top = -(grid.history_size() as i32);
        (top..grid.screen_lines() as i32)
            .map(|line| (0..grid.columns()).map(|col| grid[Line(line)][Column(col)].clone()).collect())
            .collect()
    }

    #[test]
    fn compacting_rows_after_a_resize_keeps_every_cell() {
        let (tx, _rx) = mpsc::unbounded();
        let size = GridSize { cols: 60, rows: 10, cell_width: 8, cell_height: 18 };
        let term = new_term(size, 5_000, EventProxy::new(tx));
        let mut parser: Processor = Processor::new();
        {
            let mut t = term.lock();
            // More than the Scrollback holds, in color, some lines long enough to wrap.
            for i in 0..6_000 {
                let tail = "x".repeat(i % 90);
                parser.advance(&mut *t, format!("\x1b[3{}mline {i}\x1b[0m {tail}\x1b[1m!\x1b[0m\r\n", i % 8).as_bytes());
            }
            t.resize(GridSize { cols: 61, ..size }.term_size());
        }
        let before = rows(&*term.lock());
        let text = scrollback_text(&*term.lock());
        // Widening rejoined some wrapped lines; the Scrollback is still full of output.
        let history = term.lock().grid().history_size();
        assert!(history > 4_900);

        // A pass for a width the terminal no longer has changes nothing.
        compact_rows(&term, 60);
        assert_eq!(rows(&*term.lock()), before);

        compact_rows(&term, 61);
        let t = term.lock();
        assert_eq!(rows(&*t), before);
        assert_eq!(scrollback_text(&*t), text);
        assert_eq!(t.grid().history_size(), history);
        let grid = t.grid();
        let top = -(grid.history_size() as i32);
        assert!((top..grid.screen_lines() as i32).all(|line| grid[Line(line)].len() == 61));
    }

    /// Output that leaves rows with every kind of tail: colored backgrounds to the edge, underlined
    /// spaces, wide characters, wrapped lines, links, combining characters, tabs, blank lines.
    /// Links have ids: a link without one gets a new id each time it is parsed.
    fn varied_output(i: usize) -> String {
        match i % 9 {
            0 => format!("\x1b[3{}mline {i}\x1b[0m {}\r\n", i % 8, "x".repeat(i % 70)),
            1 => format!("\x1b[44mblue to the edge {i}\x1b[K\x1b[0m\r\n"),
            2 => format!("under\x1b[4m      \x1b[0m{i}\r\n"),
            3 => format!("wide \u{4e16}\u{754c}\u{4e16}\u{754c}\u{4e16}\u{754c}\u{4e16}\u{754c}\u{4e16}\u{754c} {i}\r\n"),
            4 => format!("\x1b]8;id={i};https://example.com/{i}\x07link\x1b]8;;\x07 e\u{301} tab\there\r\n"),
            5 => "\r\n".into(),
            // Scrolls while the background is set: those rows are reset to green.
            6 => format!("\x1b[42mgreen {i}\r\n\x1b[0m"),
            7 => format!("{}\r\n", "long ".repeat(15)),
            _ => format!("\x1b[7m inverse {i} \x1b[0m\r\n"),
        }
    }

    /// Ours trims its Scrollback rows (with a Scrollback big enough for that), and compacts them
    /// after resizing; the plain terminal is alacritty's own.
    #[test]
    fn resizing_keeps_every_cell_the_terminal_would_keep() {
        resizing_keeps_every_cell(300);
        resizing_keeps_every_cell(5_000);
    }

    fn resizing_keeps_every_cell(scrollback: usize) {
        let size = GridSize { cols: 40, rows: 8, cell_width: 8, cell_height: 18 };
        let ours = new_term(size, scrollback, EventProxy::new(mpsc::unbounded().0));
        let plain = Arc::new(FairMutex::new(Term::new(terminal_config(scrollback), &size.term_size(), EventProxy::new(mpsc::unbounded().0))));
        let mut parsers: [Processor; 2] = [Processor::new(), Processor::new()];
        // Ours is trimmed whenever its output pauses, as in the app.
        let mut feed = |from: usize, to: usize| {
            for i in from..to {
                let text = varied_output(i);
                parsers[0].advance(&mut *ours.lock(), text.as_bytes());
                parsers[1].advance(&mut *plain.lock(), text.as_bytes());
                if i % 1_500 == 0 {
                    trim_scrollback(&ours, &AtomicBool::new(false));
                }
            }
            trim_scrollback(&ours, &AtomicBool::new(false));
        };
        let same = |when: &str| {
            let (a, b) = (ours.lock(), plain.lock());
            assert_eq!(a.grid().history_size(), b.grid().history_size(), "{when}");
            assert_eq!(a.grid().cursor.point, b.grid().cursor.point, "{when}");
            assert!(rows(&*a) == rows(&*b), "{when}: the rows differ");
            assert_eq!(scrollback_text(&*a), scrollback_text(&*b), "{when}");
        };
        // A full Scrollback, so new output recycles the oldest rows.
        let fill = scrollback + 200;
        // Enough output to recycle every row (a resize leaves room for 1,000 more rows first).
        let recycle = scrollback + 1_700;
        feed(0, fill);
        same("before resizing");
        if scrollback >= TRIM_MIN_SCROLLBACK {
            let t = ours.lock();
            let grid = t.grid();
            let trimmed = (1..=grid.history_size() as i32).filter(|&line| grid[Line(-line)].is_trimmed()).count();
            assert!(trimmed > grid.history_size() / 2, "only {trimmed} rows trimmed");
        }
        // One column wider, much wider, narrower, wider within what the rows had room for, and
        // wider than ever; after each, enough output to recycle every row, which resets them
        // (a resize leaves the terminal room for 1,000 more rows before it reuses old ones).
        // The rows are compacted after some steps, as when the width has settled.
        let steps = [(41u16, true), (97, true), (30, false), (60, false), (50, true), (120, true)];
        let mut at = fill;
        for (cols, compact) in steps {
            let size = GridSize { cols, ..size };
            resize(&mut *ours.lock(), size);
            plain.lock().resize(size.term_size());
            same(&format!("resized to {cols}"));
            feed(at, at + recycle);
            at += recycle;
            same(&format!("output after resizing to {cols}"));
            if compact {
                compact_rows(&ours, cols as usize);
                same(&format!("compacted at {cols}"));
                feed(at, at + recycle);
                at += recycle;
                same(&format!("output after compacting at {cols}"));
            }
        }
    }

    #[test]
    fn obsolete_compaction_stops_without_changing_cells() {
        let size = GridSize { cols: 40, rows: 8, cell_width: 8, cell_height: 18 };
        let term = new_term(size, 300, EventProxy::new(mpsc::unbounded().0));
        let mut parser: Processor = Processor::new();
        for i in 0..500 {
            parser.advance(&mut *term.lock(), varied_output(i).as_bytes());
        }
        let before = rows(&*term.lock());
        let capacity = |term: &SharedTerm| {
            let t = term.lock();
            let grid = t.grid();
            (-(grid.history_size() as i32)..grid.screen_lines() as i32).map(|line| grid[Line(line)].capacity()).collect::<Vec<_>>()
        };
        let allocated = capacity(&term);
        compact_rows_until(&term, 40, &AtomicBool::new(true));
        // The width changed before the pass took its first stretch.
        compact_rows_until(&term, 39, &AtomicBool::new(false));
        assert!(rows(&*term.lock()) == before);
        assert_eq!(capacity(&term), allocated);
    }

    #[test]
    fn narrowing_rows_matches_the_original_tail_split() {
        use alacritty_terminal::grid::{GridCell, Row};
        use alacritty_terminal::term::cell::Cell;
        let size = GridSize { cols: 40, rows: 8, cell_width: 8, cell_height: 18 };
        let term = new_term(size, 100, EventProxy::new(mpsc::unbounded().0));
        let mut parser: Processor = Processor::new();
        for i in 0..200 {
            parser.advance(&mut *term.lock(), varied_output(i).as_bytes());
        }
        // Differential check against the former split-then-trim operation, including blank
        // tails, wrapped text, links, styled spaces, combining characters and wide cells.
        for cells in rows(&*term.lock()) {
            for cols in 2..=41 {
                let mut original = cells.clone();
                let expected = if cols < original.len() {
                    let mut tail = original.split_off(cols);
                    tail.truncate(tail.iter().rposition(|cell| !cell.is_empty()).map_or(0, |i| i + 1));
                    (!tail.is_empty()).then_some(tail)
                } else {
                    None
                };
                let mut row: Row<Cell> = Row::from_vec(cells.clone(), cells.len());
                assert_eq!(row.shrink(cols), expected);
                assert_eq!(row.cells(), &original);
                row.reset(&Cell::default());
                assert!(row.into_iter().all(|cell| *cell == Cell::default()));
            }
        }
    }

    #[test]
    fn blank_scrollback_is_dropped_but_output_is_kept() {
        let (tx, _rx) = mpsc::unbounded();
        let size = GridSize { cols: 20, rows: 4, cell_width: 8, cell_height: 18 };
        let term = new_term(size, 100, EventProxy::new(tx));
        let mut parser: Processor = Processor::new();
        let mut t = term.lock();
        assert!(!drop_blank_scrollback(&mut *t), "nothing to drop");
        // A repaint that scrolls blank rows up, then the prompt.
        parser.advance(&mut *t, b"\x1b[4;1H\n\n\n\x1b[Hprompt> ");
        assert_eq!(t.grid().history_size(), 3);
        assert!(drop_blank_scrollback(&mut *t));
        assert_eq!(t.grid().history_size(), 0);
        assert_eq!(scrollback_text(&*t), "prompt>\r\n");

        // Real output in the Scrollback stays, blank lines and all.
        parser.advance(&mut *t, b"\r\n\r\none\r\ntwo\r\nthree\r\n");
        assert!(t.grid().history_size() > 0);
        assert!(!drop_blank_scrollback(&mut *t));
        assert!(scrollback_text(&*t).starts_with("prompt>\r\n"));
    }

    #[test]
    fn scrollback_text_matches_the_terminals_own_text() {
        let (tx, _rx) = mpsc::unbounded();
        let size = GridSize { cols: 12, rows: 6, cell_width: 8, cell_height: 16 };
        let term = new_term(size, 100, EventProxy::new(tx));
        let mut parser: Processor = Processor::new();
        let mut t = term.lock();
        let output = [
            "plain\r\n",
            "\r\n",
            "trailing   \r\n",
            "\x1b[41m  colored bg  \x1b[0m\r\n",
            "a line long enough to wrap twice, with spaces at the wrap   x\r\n",
            "wide \u{4e16}\u{754c}\u{4e16}\u{754c}\u{4e16}\u{754c} wraps\r\n",
            "e\u{301}\u{301} combining, zero\u{200d}width\r\n",
            "tab\there\tand\tthere\r\n",
            "\x1b]8;;https://example.com\x07link\x1b]8;;\x07\r\n",
            "\u{a0}nbsp\u{a0}\r\n",
            "\r\n\r\nlast\r\n\r\n",
        ];
        for chunk in output {
            parser.advance(&mut *t, chunk.as_bytes());
            let grid = t.grid();
            let top = Point::new(Line(-(grid.history_size() as i32)), Column(0));
            let bottom = Point::new(Line(grid.screen_lines() as i32 - 1), grid.last_column());
            assert_eq!(scrollback_text(&*t), tidy_export(&t.bounds_to_string(top, bottom)), "after {chunk:?}");
        }
        assert!(scrollback_text(&*t).starts_with("plain\r\n\r\ntrailing\r\n"));
        drop(t);
        let blank = new_term(size, 100, EventProxy::new(mpsc::unbounded().0));
        assert_eq!(scrollback_text(&*blank.lock()), "");
    }

    #[test]
    fn scrollback_text_includes_history_and_drops_colors() {
        let (tx, _rx) = mpsc::unbounded();
        let size = GridSize { cols: 20, rows: 3, cell_width: 8, cell_height: 16 };
        let term = new_term(size, 100, EventProxy::new(tx));
        let mut parser: Processor = Processor::new();
        let mut t = term.lock();
        for i in 1..=6 {
            parser.advance(&mut *t, format!("\x1b[31mline {i}\x1b[0m\r\n").as_bytes());
        }
        let text = scrollback_text(&*t);
        assert_eq!(text, "line 1\r\nline 2\r\nline 3\r\nline 4\r\nline 5\r\nline 6\r\n");
    }

    /// A terminal whose replies to the program land in the returned channel.
    fn replying_term() -> (SharedTerm, EventProxy, tokio::sync::mpsc::UnboundedReceiver<ssh::Command>) {
        let (tx, _rx) = mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let (input_tx, input_rx) = tokio::sync::mpsc::unbounded_channel();
        proxy.set_responder(InputSink::Ssh(input_tx));
        let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
        proxy.set_size(size);
        proxy.set_palette(&crate::theme::TerminalPalette::dark());
        (new_term(size, 100, proxy.clone()), proxy, input_rx)
    }

    fn replies(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ssh::Command>) -> String {
        let mut out = Vec::new();
        while let Ok(command) = rx.try_recv() {
            if let ssh::Command::Input(bytes) = command.now() {
                out.extend(bytes);
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn color_and_size_queries_are_answered_in_order() {
        let (term, _proxy, mut rx) = replying_term();
        let mut parser: Processor = Processor::new();
        // What neovim sends at startup: background color, then primary device attributes.
        parser.advance(&mut *term.lock(), b"\x1b]11;?\x1b\\\x1b[c");
        let bg = crate::theme::TerminalPalette::dark().background;
        let want_bg = format!("\x1b]11;rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}\x1b\\", bg.r, bg.g, bg.b);
        assert_eq!(replies(&mut rx), format!("{want_bg}\x1b[?6c"));

        // Text area in pixels (CSI 14 t) and in cells (CSI 18 t).
        parser.advance(&mut *term.lock(), b"\x1b[14t\x1b[18t");
        assert_eq!(replies(&mut rx), "\x1b[4;432;720t\x1b[8;24;80t");

        // Palette entry (OSC 4) and cursor position (DSR 6).
        parser.advance(&mut *term.lock(), b"\x1b]4;196;?\x07\x1b[3;5H\x1b[6n");
        assert_eq!(replies(&mut rx), "\x1b]4;196;rgb:ffff/0000/0000\x07\x1b[3;5R");
    }

    #[test]
    fn unfinished_synchronized_updates_are_shown_after_the_timeout() {
        let (term, proxy, _rx) = replying_term();
        let mut output = ssh::Output::default();
        output.feed(&term, &proxy, b"before\x1b[?2026hinside");
        assert!(output.sync_deadline().is_some());
        let text = || scrollback_text(&*term.lock());
        assert_eq!(text(), "before\r\n");
        output.flush(&term, &proxy);
        assert_eq!(text(), "beforeinside\r\n");
        assert!(output.sync_deadline().is_none());

        // A finished update is applied as soon as it ends.
        output.feed(&term, &proxy, b"\x1b[?2026h\r\nnext");
        output.feed(&term, &proxy, b"\x1b[?2026l");
        assert_eq!(text(), "beforeinside\r\nnext\r\n");
    }

    #[test]
    fn chunked_ssh_output_preserves_utf8_escapes_sync_and_replies() {
        // Move every part of the sequence across the actual production chunk boundary.
        for shift in 0..40 {
            let (term, proxy, mut replies_rx) = replying_term();
            let (reference, _reference_proxy, mut reference_rx) = replying_term();
            let mut bytes = vec![b'x'; 32 * 1024 - shift];
            bytes.extend_from_slice("日本 e\u{301}\x1b[31mERROR\x1b[0m\x1b[6n\x1b[?2026h".as_bytes());
            bytes.extend_from_slice(&b"buffered\r\n".repeat(4000));
            let mut output = ssh::Output::default();
            let mut parser: Processor = Processor::new();
            output.feed(&term, &proxy, &bytes);
            parser.advance(&mut *reference.lock(), &bytes);
            assert!(output.sync_deadline().is_some());
            assert_eq!(rows(&*term.lock()), rows(&*reference.lock()), "inside sync, shift {shift}");
            let end = b"\x1b[?2026l\x1b[6n";
            output.feed(&term, &proxy, end);
            parser.advance(&mut *reference.lock(), end);
            assert!(output.sync_deadline().is_none());
            assert_eq!(rows(&*term.lock()), rows(&*reference.lock()), "after sync, shift {shift}");
            assert_eq!(term.lock().grid().cursor.point, reference.lock().grid().cursor.point);
            assert_eq!(replies(&mut replies_rx), replies(&mut reference_rx), "shift {shift}");
        }
    }

    #[test]
    fn awaited_text_in_ssh_output_is_reported_once() {
        let (term, proxy, _replies) = replying_term();
        let (tx, mut rx) = mpsc::unbounded();
        let proxy = EventProxy { tx, ..proxy };
        let appeared = |rx: &mut mpsc::UnboundedReceiver<SessionEvent>| {
            std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|e| if let SessionEvent::Appeared(id) = e { Some(id) } else { None }).collect::<Vec<_>>()
        };
        let mut output = ssh::Output::default();
        let wait = wait_for::WaitFor::new("# ", true);
        let id = wait.id();
        proxy.wait_for(Some(wait));
        output.feed(&term, &proxy, b"sudo -i # really
");
        assert!(appeared(&mut rx).is_empty(), "the echoed command line doesn't count");
        output.feed(&term, &proxy, b"[1;31mroot@web01[0m:~");
        output.feed(&term, &proxy, b"# ");
        assert_eq!(appeared(&mut rx), [id]);
        output.feed(&term, &proxy, b"
root@web01:~# ");
        assert!(appeared(&mut rx).is_empty(), "reported once");

        proxy.wait_for(Some(wait_for::WaitFor::new("done", false)));
        proxy.wait_for(None);
        output.feed(&term, &proxy, b"done");
        assert!(appeared(&mut rx).is_empty(), "no longer watched");
    }

    #[test]
    fn wakeups_are_coalesced_until_the_ui_catches_up() {
        let (tx, mut rx) = mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        for _ in 0..1000 {
            proxy.send_event(Event::Wakeup);
        }
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Wakeup)));
        assert!(rx.try_recv().is_err());
        proxy.clear_dirty();
        proxy.send_event(Event::Wakeup);
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Wakeup)));
    }

    /// A write the other side holds up stops when the Session is closed; what was typed
    /// meanwhile is kept, in order.
    #[test]
    fn a_held_up_write_stops_when_the_session_closes() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<&str>();
            let mut queued = std::collections::VecDeque::new();
            tx.send("a").unwrap();
            tx.send("b").unwrap();
            tx.send("close").unwrap();
            let ended = super::unless_ended(std::future::pending::<()>(), &mut rx, &mut queued, |c| *c == "close").await;
            assert_eq!(ended, Err(Some("close")));
            assert_eq!(queued, ["a", "b"]);
            let done = super::unless_ended(async { 7 }, &mut rx, &mut queued, |c| *c == "close").await;
            assert_eq!(done, Ok(7));
        });
    }

    /// A Wakeup from a superseded connection attempt is dropped, so it mustn't hold back the
    /// current attempt's: the screen would stop repainting.
    #[test]
    fn a_superseded_attempts_wakeup_does_not_block_the_current_ones() {
        let (tx, mut rx) = mpsc::unbounded();
        let terminal = EventProxy::new(tx);
        let old = terminal.attempt();
        let current = terminal.attempt();
        old.send_event(Event::Wakeup);
        assert!(rx.try_recv().is_err());
        current.send_event(Event::Wakeup);
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Wakeup)));
    }

    /// Found by fuzzing (`fuzz_terminal_output`): copying a row that wraps a wide character onto
    /// the next row. alacritty's `line_to_string` took that character from the row *above*:
    /// on the top row of the Scrollback that panicked, elsewhere the copy got another row's
    /// first character. Komando copies through it for a selection (`selection_to_string`) and,
    /// for rows with a tab, for Copy output (`scrollback_text`), which must not then write the
    /// character twice.
    #[test]
    fn copying_a_row_that_wraps_a_wide_character() {
        // `fill` x's after `prefix` reach the last column, where the emoji doesn't fit.
        let term_with = |prefix: &[u8], fill: usize| {
            let (term, _proxy, _rx) = replying_term();
            let mut parser: Processor = Processor::new();
            let mut bytes = prefix.to_vec();
            bytes.extend(std::iter::repeat_n(b'x', fill));
            bytes.extend("\u{1F600} done".as_bytes());
            parser.advance(&mut *term.lock(), &bytes);
            term
        };
        let copy = |term: &SharedTerm, line: i32| {
            let t = term.lock();
            let (start, end) = (Point::new(Line(line), Column(0)), Point::new(Line(line), t.grid().last_column()));
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.bounds_to_string(start, end)))
        };
        let wrapped = format!("{}\u{1F600}", "x".repeat(79));
        assert_eq!(copy(&term_with(b"A\r\n", 79), 1).expect("copying a lower row"), wrapped);
        assert_eq!(copy(&term_with(b"", 79), 0).expect("copying the top row"), wrapped);

        // Copy output: once, whether the row has a tab or not, at the top or lower down.
        for (prefix, fill) in [(&b""[..], 79), (b"A\r\n", 79), (b"\t", 71), (b"A\r\n\t", 71)] {
            let term = term_with(prefix, fill);
            let t = term.lock();
            let row = if prefix.starts_with(b"A") { 1 } else { 0 };
            assert!(t.grid()[Line(row)][t.grid().last_column()].flags.contains(alacritty_terminal::term::cell::Flags::LEADING_WIDE_CHAR_SPACER));
            let exported = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scrollback_text(&*t))).expect("Copy output");
            let line = format!("{}{}\u{1F600} done\r\n", if prefix.ends_with(b"\t") { "\t" } else { "" }, "x".repeat(fill));
            let want = if prefix.starts_with(b"A") { format!("A\r\n{line}") } else { line };
            assert_eq!(exported, want, "{prefix:?}");
        }
    }

    #[test]
    fn scrollback_text_raw_lines_matches_terminals_own_text() {
        let size = GridSize { cols: 30, rows: 4, cell_width: 8, cell_height: 18 };
        let term = new_term(size, 500, EventProxy::new(mpsc::unbounded().0));
        let mut parser: Processor = Processor::new();
        // Big enough to enter the raw-line fast path (`min_bytes = 1024`), mixing SGR, UTF-8,
        // CJK, wrapping, trailing spaces, CSI K, tabs, and blank lines.
        let mut bytes = Vec::new();
        for i in 0..80 {
            let line = match i % 8 {
                0 => format!("\x1b[2m2026-11-13\x1b[0m \x1b[31mERROR\x1b[0m line {i}\r\n"),
                1 => format!("\x1b[32mwrapped\x1b[0m {} end\r\n", "abcde".repeat(8)),
                2 => format!("UTF-8 café Привет 日本語 {i}\r\n"),
                3 => "\x1b[41mred trailing   \x1b[0m   \r\n".into(),
                4 => format!("tab\tcol\t{i}\x1b[K\r\n"),
                5 => "\r\n".into(),
                6 => format!("{}   next\r\n", "x".repeat(27)),
                _ => format!("plain line {i}   \r\n"),
            };
            bytes.extend_from_slice(line.as_bytes());
        }
        parser.advance(&mut *term.lock(), &bytes);
        let t = term.lock();
        let grid = t.grid();
        let raw_count = (1..=grid.history_size() as i32).filter(|&l| grid.is_raw(Line(-l))).count();
        assert!(raw_count > 50, "expected raw lines in scrollback, got {raw_count}");
        // Also touch one raw line so its `OnceCell` is populated while still raw.
        let _ = &grid[Line(-1)];
        let got = scrollback_text(&*t);
        let start = Point::new(Line(-(grid.history_size() as i32)), Column(0));
        let end = Point::new(Line(grid.screen_lines() as i32 - 1), grid.last_column());
        let expected = tidy_export(&t.bounds_to_string(start, end));
        assert_eq!(got, expected);
    }

    /// Fuzzed: terminal output as a server could send it, through the SSH output path, with
    /// resizes in between (0xF8 'R' cols rows), then export and compaction. Widths start at 2
    /// columns, as the terminal view's do: alacritty can't place a wide character in one. Nothing panics,
    /// the cursor stays on the grid, and the grid keeps the size it was given.
    #[test]
    fn fuzz_terminal_output() {
        let seed = b"\x1b[?1049h\x1b[2J\x1b[H\x1b[31mERROR\x1b[0m e\xcc\x81 \xe6\x97\xa5\xe6\x9c\xac\r\n\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\x1b[?2026h\xf8R\x28\x10\x1b[10;5r\x1b[5S\x1b[?2026l\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;0\x07\x1b[?1049l\x1b[6n\x1b]11;?\x07";
        let dictionary: &[&[u8]] = &[
            b"\xf8R\x01\x01", b"\xf8R\xff\xff", b"\xf8R\x00\x05", b"\xf8", b"\x1b[", b"\x1b]", b"\x07", b"\x1b\\", b"\x1bP", b"\x1b[?2026h", b"\x1b[?2026l",
            b"\x1b[?1049h", b"\x1b[?1049l", b"\x1b[?6h", b"\x1b[r", b"\x1b[999;999H", b"\x1b[4294967295C", b"\x1b[0;0r", b"\x1b[3J", b"\x1b[@", b"\x1b[999P", b"\x1b[999L",
            b"\x1b[999M", b"\x1b[999X", b"\x1b[999b", b"\x1b#8", b"\x1b[?3h", b"\x1b[?7l", b"\x1b[g", b"\x1b[3g", b"\x1bH", b"\t", b"\x1b[999I", b"\x1b[999Z", b"\x1b]8;;x\x1b\\",
            b"\x1b]52;c;aGVsbG8=\x07", b"\x1b]4;1;?\x07", b"\x1b]133;A\x07", b"\x1b]133;D;1\x07", b"\x1b]7;file:///tmp\x07", b"\x1b[38;2;1;2;3m", b"\x1b[38:5:9m", b"\x1b[>c",
            b"\x1b[14t", b"\x1b[18t", b"\x1b[22;0t", b"\x1b[23;0t", b"\x1b%G", b"\x1b(0", b"\x0e", b"\x0f", "\u{1F600}".as_bytes(), "\u{300}".as_bytes(), "\u{fe0f}".as_bytes(),
            "\u{200d}".as_bytes(), "\u{3000}".as_bytes(), b"\r\n", b"\x08", b"\x7f",
        ];
        crate::fuzz::run("terminal output", &[seed], dictionary, |input| {
            let (term, proxy, _rx) = replying_term();
            let mut output = ssh::Output::default();
            for part in input.split(|b| *b == 0xf8) {
                match part {
                    [b'R', cols, rows, rest @ ..] => {
                        let size = GridSize { cols: 2 + u16::from(*cols) % 299, rows: 1 + u16::from(*rows) % 100, cell_width: 9, cell_height: 18 };
                        proxy.set_size(size);
                        resize(&mut *term.lock(), size);
                        compact_rows(&term, usize::from(size.cols));
                        let t = term.lock();
                        assert_eq!((t.columns(), t.screen_lines()), (usize::from(size.cols), usize::from(size.rows)), "the grid didn't take its size");
                        drop(t);
                        output.feed(&term, &proxy, rest);
                    }
                    _ => output.feed(&term, &proxy, part),
                }
            }
            output.flush(&term, &proxy);
            let t = term.lock();
            let cursor = t.grid().cursor.point;
            assert!(cursor.column.0 < t.columns() && cursor.line.0 >= 0 && (cursor.line.0 as usize) < t.screen_lines(), "the cursor left the grid: {cursor:?}");
            let text = scrollback_text(&*t);
            assert!(!text.contains('\0'));
            let _ = tidy_export(&text);
            drop(t);
            drop_blank_scrollback(&mut *term.lock());
        });
    }
}
