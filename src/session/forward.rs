//! Port Forwards over an SSH Session's connection (see `model::PortForward`).
//!
//! They start once every hop has signed in and stop with the Session: `start` returns a
//! `JoinSet` whose tasks own every listener and connection, so dropping it closes them all.
//! Local and SOCKS forwards listen here and open a `direct-tcpip` channel per connection;
//! a Remote forward asks the server to listen, and the server opens a `forwarded-tcpip`
//! channel per connection, which `ssh::Client` hands to `RemoteForwards::accept`.
//!
//! The SSH side is reached through `Opener`, so the listening and SOCKS halves are tested
//! here against plain TCP.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::model::{ForwardKind, PortForward};

/// Where one Port Forward is, as the session strip shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardState {
    /// Binding its port, or waiting for the server to.
    Starting,
    /// Listening. `problem` is why the latest connection through it failed, until one works.
    Open { connections: usize, problem: Option<String> },
    /// It could not listen, and stays off until the Session reconnects.
    Failed(String),
}

/// A Port Forward's state, sent to the Session's view whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardStatus {
    /// Its place in the Session's list: the Project's forwards first, then the Host's.
    pub index: usize,
    pub forward: PortForward,
    pub state: ForwardState,
}

/// Where a forward's state changes go.
pub type Report = Arc<dyn Fn(ForwardStatus) + Send + Sync>;

/// A two-way byte stream: an SSH channel, or a TCP connection in tests.
pub trait Tunnel: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Tunnel for T {}

pub type BoxTunnel = Box<dyn Tunnel>;
type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Opens a channel to `host:port` from the server's side, for a connection that came from
/// `from` here. Its error is the sentence to show.
pub type Opener = Arc<dyn Fn(String, u16, SocketAddr) -> BoxFuture<Result<BoxTunnel, OpenError>> + Send + Sync>;

/// Why the server didn't open a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The server forbids forwarding (sshd's AllowTcpForwarding, or a `permitopen` limit).
    Prohibited,
    /// The server tried and couldn't reach the address.
    Unreachable,
    /// Anything else, already worded.
    Other(String),
}

impl OpenError {
    fn sentence(&self, target: &str) -> String {
        match self {
            OpenError::Prohibited => "The server doesn't allow port forwarding (its AllowTcpForwarding setting).".into(),
            OpenError::Unreachable => format!("The server couldn't connect to {target}."),
            OpenError::Other(why) => format!("Couldn't open a channel to {target}: {why}"),
        }
    }

    /// SOCKS5's reply code for it.
    fn socks_reply(&self) -> u8 {
        match self {
            OpenError::Prohibited => 0x02,
            OpenError::Unreachable => 0x05,
            OpenError::Other(_) => 0x01,
        }
    }
}

/// Buffer size per direction when carrying a forwarded connection: two full SSH packets
/// (32 KiB each), rather than tokio's 8 KiB default which splits every SSH packet into four
/// writes and four reads.
const COPY_BUFFER: usize = 64 * 1024;

/// One forward's state, reported whenever it changes.
#[derive(Default)]
struct TrackerState {
    connections: usize,
    problem: Option<String>,
}

struct Tracker {
    index: usize,
    forward: PortForward,
    report: Report,
    state: Mutex<TrackerState>,
}

impl Tracker {
    fn new(index: usize, forward: PortForward, report: Report) -> Arc<Self> {
        let tracker = Arc::new(Self { index, forward, report, state: Mutex::new(TrackerState::default()) });
        tracker.send(ForwardState::Starting);
        tracker
    }

    fn send(&self, state: ForwardState) {
        (self.report)(ForwardStatus { index: self.index, forward: self.forward.clone(), state });
    }

    fn send_open(&self) {
        let state = self.state.lock().unwrap();
        self.send(ForwardState::Open { connections: state.connections, problem: state.problem.clone() });
    }

    fn failed(&self, why: String) {
        log::warn!("port forward {}: {why}", self.forward.label());
        self.send(ForwardState::Failed(why));
    }

    /// A connection went through: it clears the last problem.
    fn connected(&self) {
        let mut state = self.state.lock().unwrap();
        state.connections += 1;
        state.problem = None;
        self.send(ForwardState::Open { connections: state.connections, problem: None });
    }

    fn disconnected(&self) {
        let mut state = self.state.lock().unwrap();
        state.connections = state.connections.saturating_sub(1);
        self.send(ForwardState::Open { connections: state.connections, problem: state.problem.clone() });
    }

    fn problem(&self, why: String) {
        log::info!("port forward {}: {why}", self.forward.label());
        let mut state = self.state.lock().unwrap();
        state.problem = Some(why);
        self.send(ForwardState::Open { connections: state.connections, problem: state.problem.clone() });
    }

    /// Carry bytes both ways until either side closes, counted as an open connection.
    async fn carry(&self, mut near: impl AsyncRead + AsyncWrite + Unpin, mut far: BoxTunnel) {
        self.connected();
        let _ = tokio::io::copy_bidirectional_with_sizes(&mut near, &mut far, COPY_BUFFER, COPY_BUFFER).await;
        let _ = far.shutdown().await;
        self.disconnected();
    }
}

/// Connections through a Session's Remote forwards at a time: the server decides how many it
/// opens, and each takes a socket here.
const MAX_REMOTE_CONNECTIONS: usize = 256;

#[derive(Default)]
struct RemoteForwardsState {
    trackers: HashMap<u32, Arc<Tracker>>,
    tasks: Vec<tokio::task::AbortHandle>,
    closed: bool,
}

/// Remote forwards the server listens for, by the port it listens on, so its
/// `forwarded-tcpip` channels reach the right address here. Shared with `ssh::Client`.
#[derive(Clone, Default)]
pub struct RemoteForwards(Arc<Mutex<RemoteForwardsState>>);

impl RemoteForwards {
    /// A connection the server took on port `port`: carry it to the forward's address here.
    /// False if no forward listens there (the caller rejects the channel).
    pub fn accept(&self, port: u32, channel: BoxTunnel) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.closed {
            return false;
        }
        let Some(tracker) = state.trackers.get(&port).cloned() else { return false };
        state.tasks.retain(|handle| !handle.is_finished());
        if state.tasks.len() >= MAX_REMOTE_CONNECTIONS {
            tracker.problem(format!("The server opened more than {MAX_REMOTE_CONNECTIONS} connections at once."));
            return false;
        }
        let handle = tokio::spawn(async move {
            let target = tracker.forward.target();
            match TcpStream::connect((tracker.forward.to_host.as_str(), tracker.forward.to_port)).await {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    tracker.carry(stream, channel).await;
                }
                Err(err) => tracker.problem(format!("Couldn't connect to {target} from this computer: {}.", describe_io(&err))),
            }
        })
        .abort_handle();
        state.tasks.push(handle);
        true
    }

    /// Stop accepting new remote-forward channels and abort every active or pending connection.
    pub fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        state.trackers.clear();
        for handle in state.tasks.drain(..) {
            handle.abort();
        }
    }
}

/// Active forward tasks and remote-forward connection handles for a Session. Dropping it
/// closes every local listener and cancels every in-flight remote-forward connection.
pub struct RunningForwards {
    _tasks: JoinSet<()>,
    remote: RemoteForwards,
}

impl Drop for RunningForwards {
    fn drop(&mut self) {
        self.remote.close();
    }
}

/// Asks the server to listen for a Remote forward. `Ok` once it does.
pub type Listen = Arc<dyn Fn(String, u32) -> BoxFuture<Result<(), String>> + Send + Sync>;

/// Start every forward. Each reports `Starting`, then `Open` or `Failed`; the returned guard
/// keeps them running until dropped.
pub fn start(forwards: &[PortForward], open: Opener, listen: Listen, remote: &RemoteForwards, report: Report) -> RunningForwards {
    let mut tasks = JoinSet::new();
    for (index, forward) in forwards.iter().enumerate() {
        let tracker = Tracker::new(index, forward.clone(), report.clone());
        match forward.kind {
            ForwardKind::Local | ForwardKind::Socks => {
                tasks.spawn(serve(tracker, open.clone()));
            }
            ForwardKind::Remote => {
                let (listen, remote) = (listen.clone(), remote.clone());
                tasks.spawn(async move {
                    // OpenSSH's "localhost" listens on loopback only; "" on every interface, if
                    // the server's GatewayPorts lets clients choose.
                    let address = if tracker.forward.open_to_network { "" } else { "localhost" };
                    let port = u32::from(tracker.forward.port);
                    // Another of the Session's forwards has the port already: the server's
                    // connections there stay with it, and this one doesn't ask the server.
                    let claimed = {
                        let mut state = remote.0.lock().unwrap();
                        if state.closed {
                            return;
                        }
                        match state.trackers.entry(port) {
                            std::collections::hash_map::Entry::Occupied(_) => false,
                            std::collections::hash_map::Entry::Vacant(vacant) => {
                                vacant.insert(tracker.clone());
                                true
                            }
                        }
                    };
                    if !claimed {
                        return tracker.failed(remote_taken(tracker.forward.port));
                    }
                    match listen(address.to_string(), port).await {
                        Ok(()) => tracker.send_open(),
                        Err(why) => {
                            let mut state = remote.0.lock().unwrap();
                            if state.trackers.get(&port).is_some_and(|owner| Arc::ptr_eq(owner, &tracker)) {
                                state.trackers.remove(&port);
                            }
                            drop(state);
                            tracker.failed(why);
                        }
                    }
                });
            }
        }
    }
    RunningForwards { _tasks: tasks, remote: remote.clone() }
}

/// The sentence for a Remote forward whose port another forward of the Session listens on.
pub fn remote_taken(port: u16) -> String {
    format!("Another port forward of this session already listens on port {port} on the host. Pick another port for one of them.")
}

/// The sentence for a Remote forward the server refused.
pub fn remote_refused(port: u16) -> String {
    format!(
        "The server didn't listen on port {port}. The port may be in use there, or below 1024, or its sshd may not \
         allow forwarding (AllowTcpForwarding)."
    )
}

/// Listen for a Local or SOCKS forward and carry each connection through the server.
async fn serve(tracker: Arc<Tracker>, open: Opener) {
    let (main, extra) = match bind(tracker.forward.port, tracker.forward.open_to_network).await {
        Ok(listeners) => listeners,
        Err(why) => return tracker.failed(why),
    };
    tracker.send_open();
    let mut connections = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = main.accept() => accepted,
            accepted = async { extra.as_ref().expect("a second listener").accept().await }, if extra.is_some() => accepted,
            // Finished connections leave the set, so it doesn't grow for as long as the Session runs.
            Some(_) = connections.join_next(), if !connections.is_empty() => continue,
        };
        let (stream, from) = match accepted {
            Ok(accepted) => accepted,
            Err(err) => {
                // Out of file handles, or a connection reset before it was taken: try again shortly.
                log::warn!("port forward {}: accept failed: {err}", tracker.forward.label());
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let (tracker, open) = (tracker.clone(), open.clone());
        connections.spawn(async move {
            match tracker.forward.kind {
                ForwardKind::Socks => socks(&tracker, stream, from, &open).await,
                _ => {
                    let forward = &tracker.forward;
                    match open(forward.to_host.clone(), forward.to_port, from).await {
                        Ok(channel) => tracker.carry(stream, channel).await,
                        Err(err) => tracker.problem(err.sentence(&forward.target())),
                    }
                }
            }
        });
    }
}

/// The listeners for `port` here: IPv4 must work; IPv6 is added when it does too, so programs
/// that try `localhost` as `::1` first still connect.
async fn bind(port: u16, open_to_network: bool) -> Result<(TcpListener, Option<TcpListener>), String> {
    let (v4, v6): (IpAddr, IpAddr) = if open_to_network {
        (Ipv4Addr::UNSPECIFIED.into(), Ipv6Addr::UNSPECIFIED.into())
    } else {
        (Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into())
    };
    let main = TcpListener::bind((v4, port)).await.map_err(|err| listen_error(port, &err))?;
    let extra = match TcpListener::bind((v6, port)).await {
        Ok(listener) => Some(listener),
        // Another program on `::1` here would take the connections of every program that
        // tries `localhost` as `::1` first, with the forward shown as open.
        Err(err) if !open_to_network && err.kind() == std::io::ErrorKind::AddrInUse => return Err(listen_error(port, &err)),
        // On a system whose IPv6 sockets also take IPv4, `::` clashes with `0.0.0.0`, which
        // already covers both; there and without IPv6 this one is left out.
        Err(_) => None,
    };
    Ok((main, extra))
}

fn listen_error(port: u16, err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::AddrInUse => {
            format!("Port {port} on this computer is already in use, by another program or another session.")
        }
        std::io::ErrorKind::PermissionDenied => format!(
            "This computer doesn't let Komando listen on port {port}. Ports below 1024 need administrator rights, \
             and Windows reserves some others. Pick another port."
        ),
        _ => format!("Couldn't listen on port {port} on this computer: {}.", describe_io(err)),
    }
}

fn describe_io(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::ConnectionRefused => "nothing is listening there".into(),
        std::io::ErrorKind::TimedOut => "it didn't answer".into(),
        _ => err.to_string(),
    }
}

// ---- SOCKS5 (RFC 1928), CONNECT without authentication -------------------------------------

/// How long a SOCKS client has to say where it wants to go. A program using the proxy says so
/// at once; one that connects and stays silent would otherwise hold a socket and a task for as
/// long as the Session runs, and enough of them run this computer out of sockets.
// Shortened only for this crate's unit tests; integration tests (`tests/forwards.rs`) link the
// library as the app does and get the full timeout.
const HANDSHAKE_TIMEOUT: std::time::Duration =
    if cfg!(test) { std::time::Duration::from_millis(300) } else { std::time::Duration::from_secs(10) };

/// Where a SOCKS client asked to connect.
#[derive(Debug, PartialEq, Eq)]
struct SocksRequest {
    host: String,
    port: u16,
}

/// Why a SOCKS client's request is refused, with the reply to send (if any).
#[derive(Debug, PartialEq, Eq)]
enum SocksRefusal {
    /// It spoke SOCKS4, or not SOCKS at all: close without a reply.
    NotSocks5 { version: u8 },
    /// It offers only authentication methods Komando doesn't take.
    NoMethod,
    /// A command other than CONNECT (BIND, UDP ASSOCIATE): reply `0x07`.
    Command(u8),
    /// An address type that doesn't exist: reply `0x08`.
    AddressType(u8),
}

/// Read a SOCKS5 greeting and request, answering the greeting. `Err(None)` when the client
/// went away; `Err(Some(_))` for a request to refuse.
async fn socks_handshake(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<SocksRequest, Option<SocksRefusal>> {
    let gone = |_| None;
    let [version, methods] = read_array::<2>(stream).await.map_err(gone)?;
    if version != 5 {
        return Err(Some(SocksRefusal::NotSocks5 { version }));
    }
    let mut offered = [0u8; 256];
    let offered = &mut offered[..methods as usize];
    stream.read_exact(offered).await.map_err(gone)?;
    if !offered.contains(&0) {
        let _ = stream.write_all(&[5, 0xff]).await;
        return Err(Some(SocksRefusal::NoMethod));
    }
    stream.write_all(&[5, 0]).await.map_err(gone)?;
    let [req_version, command, reserved, kind] = read_array::<4>(stream).await.map_err(gone)?;
    if req_version != 5 {
        return Err(Some(SocksRefusal::NotSocks5 { version: req_version }));
    }
    if reserved != 0 {
        return Err(None);
    }
    let host = match kind {
        1 => Ipv4Addr::from(read_array::<4>(stream).await.map_err(gone)?).to_string(),
        4 => Ipv6Addr::from(read_array::<16>(stream).await.map_err(gone)?).to_string(),
        3 => {
            let [len] = read_array::<1>(stream).await.map_err(gone)?;
            if len == 0 {
                return Err(None);
            }
            let mut name = [0u8; 256];
            let name = &mut name[..len as usize];
            stream.read_exact(name).await.map_err(gone)?;
            let host = std::str::from_utf8(name).map_err(|_| None)?;
            if host.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(None);
            }
            host.to_string()
        }
        other => return Err(Some(SocksRefusal::AddressType(other))),
    };
    let port = u16::from_be_bytes(read_array::<2>(stream).await.map_err(gone)?);
    if command != 1 {
        return Err(Some(SocksRefusal::Command(command)));
    }
    Ok(SocksRequest { host, port })
}

async fn read_array<const N: usize>(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

/// A SOCKS5 reply with `code` and an empty IPv4 address (clients don't use it).
fn socks_reply(code: u8) -> [u8; 10] {
    [5, code, 0, 1, 0, 0, 0, 0, 0, 0]
}

/// One SOCKS client: read where it wants to go, open a channel there, then carry it.
async fn socks(tracker: &Tracker, mut stream: TcpStream, from: SocketAddr, open: &Opener) {
    let Ok(handshake) = tokio::time::timeout(HANDSHAKE_TIMEOUT, socks_handshake(&mut stream)).await else {
        log::debug!("port forward {}: {from} said nothing in time, closed", tracker.forward.label());
        return;
    };
    let request = match handshake {
        Ok(request) => request,
        Err(None) => return,
        Err(Some(refusal)) => {
            let code = match refusal {
                SocksRefusal::NotSocks5 { version } => {
                    let spoke = if version == 4 { "SOCKS4" } else { "something other than SOCKS" };
                    tracker.problem(format!("A program spoke {spoke} to port {}. Set it to use SOCKS5.", tracker.forward.port));
                    None
                }
                SocksRefusal::NoMethod => {
                    tracker.problem("A program asked for a SOCKS password. Komando's SOCKS proxy takes none: turn it off there.".into());
                    None
                }
                SocksRefusal::Command(_) => Some(0x07),
                SocksRefusal::AddressType(_) => Some(0x08),
            };
            if let Some(code) = code {
                let _ = stream.write_all(&socks_reply(code)).await;
            }
            return;
        }
    };
    let target = if request.host.contains(':') { format!("[{}]:{}", request.host, request.port) } else { format!("{}:{}", request.host, request.port) };
    match open(request.host, request.port, from).await {
        Ok(channel) => {
            if stream.write_all(&socks_reply(0)).await.is_ok() {
                tracker.carry(stream, channel).await;
            }
        }
        Err(err) => {
            let _ = stream.write_all(&socks_reply(err.socks_reply())).await;
            tracker.problem(err.sentence(&target));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// An Opener that connects straight from here, as a server next to this computer would.
    fn direct() -> Opener {
        Arc::new(|host: String, port: u16, _from| {
            Box::pin(async move {
                match TcpStream::connect((host.as_str(), port)).await {
                    Ok(stream) => Ok(Box::new(stream) as BoxTunnel),
                    Err(_) => Err(OpenError::Unreachable),
                }
            })
        })
    }

    fn no_listen() -> Listen {
        Arc::new(|_, _| Box::pin(async { Err("no server".to_string()) }))
    }

    /// Collects every report, for the tests to wait on.
    fn reports() -> (Report, Arc<Mutex<Vec<ForwardStatus>>>) {
        let seen = Arc::new(Mutex::new(vec![]));
        let sink = seen.clone();
        (Arc::new(move |status| sink.lock().unwrap().push(status)), seen)
    }

    async fn until(seen: &Mutex<Vec<ForwardStatus>>, check: impl Fn(&ForwardStatus) -> bool) -> ForwardStatus {
        for _ in 0..200 {
            if let Some(found) = seen.lock().unwrap().iter().rev().find(|s| check(s)) {
                return found.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no such report in {:?}", seen.lock().unwrap());
    }

    /// An echo server on loopback, and its port.
    async fn echo() -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let (mut read, mut write) = stream.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        port
    }

    /// A port nothing listens on right now.
    async fn free_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap().port()
    }

    async fn round_trip(stream: &mut TcpStream, text: &[u8]) -> Vec<u8> {
        stream.write_all(text).await.unwrap();
        let mut back = vec![0; text.len()];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut back)).await.unwrap().unwrap();
        back
    }

    #[tokio::test]
    async fn a_local_forward_carries_a_connection_and_counts_it() {
        let target = echo().await;
        let port = free_port().await;
        let (report, seen) = reports();
        let _tasks = start(&[PortForward::local(port, "127.0.0.1", target)], direct(), no_listen(), &RemoteForwards::default(), report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        assert_eq!(round_trip(&mut client, b"hello").await, b"hello");
        // Bulk payload spanning multiple 64 KiB copy buffers round-trips intact.
        let payload: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
        assert_eq!(round_trip(&mut client, &payload).await, payload);
        until(&seen, |s| s.state == ForwardState::Open { connections: 1, problem: None }).await;
        drop(client);
        until(&seen, |s| s.state == ForwardState::Open { connections: 0, problem: None }).await;
    }

    #[tokio::test]
    async fn a_taken_port_fails_the_forward_and_says_why() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let (report, seen) = reports();
        let _tasks = start(&[PortForward::local(port, "127.0.0.1", 1)], direct(), no_listen(), &RemoteForwards::default(), report);
        let failed = until(&seen, |s| matches!(s.state, ForwardState::Failed(_))).await;
        assert_eq!(failed.state, ForwardState::Failed(format!("Port {port} on this computer is already in use, by another program or another session.")));
    }

    #[tokio::test]
    async fn a_port_taken_on_ipv6_loopback_fails_the_forward_too() {
        // Free on 127.0.0.1, taken on ::1 by another program.
        let Ok(taken) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await else {
            return eprintln!("skipped: no IPv6 loopback");
        };
        let port = taken.local_addr().unwrap().port();
        if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await.is_err() {
            return eprintln!("skipped: the port is taken on 127.0.0.1 too");
        }
        let (report, seen) = reports();
        let _tasks = start(&[PortForward::local(port, "127.0.0.1", 1)], direct(), no_listen(), &RemoteForwards::default(), report);
        // It used to open on 127.0.0.1 alone, while `localhost` reached the other program.
        let failed = until(&seen, |s| matches!(s.state, ForwardState::Failed(_) | ForwardState::Open { .. })).await;
        assert_eq!(failed.state, ForwardState::Failed(format!("Port {port} on this computer is already in use, by another program or another session.")));
    }

    #[tokio::test]
    async fn an_unreachable_target_is_a_problem_until_a_connection_works() {
        let port = free_port().await;
        let closed = free_port().await;
        let (report, seen) = reports();
        let _tasks = start(&[PortForward::local(port, "127.0.0.1", closed)], direct(), no_listen(), &RemoteForwards::default(), report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        let _client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        let status = until(&seen, |s| matches!(&s.state, ForwardState::Open { problem: Some(_), .. })).await;
        assert_eq!(
            status.state,
            ForwardState::Open { connections: 0, problem: Some(format!("The server couldn't connect to 127.0.0.1:{closed}.")) }
        );
    }

    /// Offer SOCKS5 without authentication and read the proxy's choice.
    async fn greet(stream: &mut TcpStream) -> [u8; 2] {
        stream.write_all(&[5, 1, 0]).await.unwrap();
        let mut choice = [0; 2];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut choice)).await.unwrap().unwrap();
        choice
    }

    #[tokio::test]
    async fn socks_connects_where_the_program_asks() {
        let target = echo().await;
        let port = free_port().await;
        let (report, seen) = reports();
        let _tasks = start(&[PortForward::socks(port)], direct(), no_listen(), &RemoteForwards::default(), report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;

        // By name, as browsers set to resolve through the proxy ask.
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        assert_eq!(greet(&mut client).await, [5, 0]);
        let mut request = vec![5, 1, 0, 3, 9];
        request.extend_from_slice(b"127.0.0.1");
        request.extend_from_slice(&target.to_be_bytes());
        client.write_all(&request).await.unwrap();
        let mut reply = [0; 10];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, socks_reply(0));
        assert_eq!(round_trip(&mut client, b"through socks").await, b"through socks");

        // By IPv4 address, to a closed port: refused with "connection refused".
        let closed = free_port().await;
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        assert_eq!(greet(&mut client).await, [5, 0]);
        let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
        request.extend_from_slice(&closed.to_be_bytes());
        client.write_all(&request).await.unwrap();
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, socks_reply(5));
    }

    #[tokio::test]
    async fn a_silent_socks_client_is_closed_and_does_not_hold_its_connection() {
        let port = free_port().await;
        let (report, seen) = reports();
        let _tasks = start(&[PortForward::socks(port)], direct(), no_listen(), &RemoteForwards::default(), report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        // One that connects and says nothing, and one that stops halfway through its greeting.
        let mut silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        let mut halfway = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        halfway.write_all(&[5, 2]).await.unwrap();
        for stream in [&mut silent, &mut halfway] {
            let mut byte = [0; 1];
            let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte)).await.expect("closed in time");
            assert!(matches!(read, Ok(0) | Err(_)), "closed without a reply: {read:?}");
        }
        // Neither counted as a connection, and the proxy still serves the next client.
        assert!(seen.lock().unwrap().iter().all(|s| !matches!(s.state, ForwardState::Open { connections: 1.., .. })));
        let mut next = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        assert_eq!(greet(&mut next).await, [5, 0]);
    }

    #[tokio::test]
    async fn socks_refuses_what_it_does_not_speak() {
        async fn handshake(bytes: &[u8]) -> (Result<SocksRequest, Option<SocksRefusal>>, Vec<u8>) {
            let (mut near, mut far) = tokio::io::duplex(256);
            far.write_all(bytes).await.unwrap();
            // The client has said all it will: reading past it is the end, not a wait.
            far.shutdown().await.unwrap();
            let result = socks_handshake(&mut near).await;
            drop(near);
            let mut written = vec![];
            far.read_to_end(&mut written).await.unwrap();
            (result, written)
        }
        assert_eq!(handshake(&[4, 1, 0, 80, 1, 2, 3, 4, 0]).await.0, Err(Some(SocksRefusal::NotSocks5 { version: 4 })));
        assert_eq!(handshake(&[5, 1, 2]).await, (Err(Some(SocksRefusal::NoMethod)), vec![5, 0xff]));
        // BIND to [::1]:80.
        let mut bind = vec![5, 1, 0, 5, 2, 0, 4];
        bind.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        bind.extend_from_slice(&80u16.to_be_bytes());
        assert_eq!(handshake(&bind).await.0, Err(Some(SocksRefusal::Command(2))));
        assert_eq!(handshake(&[5, 1, 0, 5, 1, 0, 9]).await.0, Err(Some(SocksRefusal::AddressType(9))));
        // A client that leaves halfway is no refusal.
        assert_eq!(handshake(&[5, 1]).await.0, Err(None));
        let mut ipv6 = vec![5, 1, 0, 5, 1, 0, 4];
        ipv6.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        ipv6.extend_from_slice(&443u16.to_be_bytes());
        assert_eq!(handshake(&ipv6).await.0, Ok(SocksRequest { host: "::1".into(), port: 443 }));
    }

    #[tokio::test]
    async fn a_remote_forward_carries_the_servers_connections_here() {
        let target = echo().await;
        let (report, seen) = reports();
        let remote = RemoteForwards::default();
        let asked = Arc::new(Mutex::new(vec![]));
        let listen: Listen = {
            let asked = asked.clone();
            Arc::new(move |address, port| {
                asked.lock().unwrap().push((address, port));
                Box::pin(async { Ok(()) })
            })
        };
        let _tasks = start(&[PortForward::remote(8080, "127.0.0.1", target)], direct(), listen, &remote, report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        assert_eq!(*asked.lock().unwrap(), [("localhost".to_string(), 8080)]);

        // The server's channel, as the near end of an in-memory pipe.
        let (channel, mut server) = tokio::io::duplex(1024);
        assert!(remote.accept(8080, Box::new(channel)));
        server.write_all(b"from the server").await.unwrap();
        let mut back = [0; 15];
        tokio::time::timeout(Duration::from_secs(5), server.read_exact(&mut back)).await.unwrap().unwrap();
        assert_eq!(&back, b"from the server");
        let (other, _) = tokio::io::duplex(16);
        assert!(!remote.accept(9090, Box::new(other)), "nothing listens on 9090");
    }

    #[tokio::test]
    async fn a_server_cannot_open_remote_connections_without_end() {
        let target = echo().await;
        let (report, seen) = reports();
        let remote = RemoteForwards::default();
        let listen: Listen = Arc::new(|_, _| Box::pin(async { Ok(()) }));
        let _tasks = start(&[PortForward::remote(8080, "127.0.0.1", target)], direct(), listen, &remote, report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        let mut open = vec![];
        for _ in 0..MAX_REMOTE_CONNECTIONS {
            let (channel, server) = tokio::io::duplex(16);
            assert!(remote.accept(8080, Box::new(channel)));
            open.push(server);
        }
        let (channel, _) = tokio::io::duplex(16);
        assert!(!remote.accept(8080, Box::new(channel)), "no room");
        // Room again once connections end.
        open.clear();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (channel, _server) = tokio::io::duplex(16);
                if remote.accept(8080, Box::new(channel)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_refused_remote_forward_fails_and_lets_go_of_its_port() {
        let (report, seen) = reports();
        let remote = RemoteForwards::default();
        let listen: Listen = Arc::new(|_, _| Box::pin(async { Err(remote_refused(80)) }));
        let _tasks = start(&[PortForward { open_to_network: true, ..PortForward::remote(80, "localhost", 3000) }], direct(), listen, &remote, report);
        let failed = until(&seen, |s| matches!(s.state, ForwardState::Failed(_))).await;
        assert_eq!(failed.state, ForwardState::Failed(remote_refused(80)));
        let (channel, _) = tokio::io::duplex(16);
        assert!(!remote.accept(80, Box::new(channel)));
    }

    /// Regression: two Remote forwards on the same port (a Host dragged into a Project that
    /// forwards the same port, see `Library::move_host`). The server listens for the first and
    /// refuses the second; the refusal must not take the working forward's connections away.
    #[tokio::test]
    async fn a_refused_duplicate_remote_forward_leaves_the_working_one_reachable() {
        let target = echo().await;
        let (report, seen) = reports();
        let remote = RemoteForwards::default();
        let taken = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let listen: Listen = {
            let taken = taken.clone();
            Arc::new(move |_, port| {
                let fresh = taken.lock().unwrap().insert(port);
                Box::pin(async move { if fresh { Ok(()) } else { Err(remote_refused(port as u16)) } })
            })
        };
        let forwards = [PortForward::remote(9000, "127.0.0.1", target), PortForward::remote(9000, "127.0.0.1", target)];
        let _tasks = start(&forwards, direct(), listen, &remote, report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        until(&seen, |s| matches!(s.state, ForwardState::Failed(_))).await;
        let (channel, _server) = tokio::io::duplex(64);
        assert!(remote.accept(9000, Box::new(channel)), "the forward shown as open must take the server's connections");
    }

    #[tokio::test]
    async fn dropping_forwards_cancels_active_remote_forward_connections() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap().port();
        let accepted = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 16];
            // Wait for EOF from the forwarded connection when teardown cancels it.
            sock.read(&mut buf).await.unwrap()
        });
        let (report, seen) = reports();
        let remote = RemoteForwards::default();
        let listen: Listen = Arc::new(|_, _| Box::pin(async { Ok(()) }));
        let forwards = start(&[PortForward::remote(9001, "127.0.0.1", target)], direct(), listen, &remote, report);
        until(&seen, |s| matches!(s.state, ForwardState::Open { .. })).await;
        let (channel, _server) = tokio::io::duplex(64);
        assert!(remote.accept(9001, Box::new(channel)));
        until(&seen, |s| matches!(s.state, ForwardState::Open { connections: 1, .. })).await;
        drop(forwards);
        assert!(!remote.accept(9001, Box::new(tokio::io::duplex(16).0)));
        let n = tokio::time::timeout(Duration::from_secs(2), accepted).await.expect("teardown closes local socket").unwrap();
        assert_eq!(n, 0);
    }

    /// Fuzzed: whatever a program sends to the SOCKS port, the handshake ends (no hang, no
    /// panic), replies only with well-formed SOCKS5 messages, and asks for a channel only
    /// for a CONNECT it read in full.
    #[test]
    fn fuzz_socks_handshakes() {
        let seeds: &[&[u8]] = &[&[5, 1, 0, 5, 1, 0, 3, 11, b'e', b'x', b'a', b'm', b'p', b'l', b'e', b'.', b'c', b'o', b'm', 0, 80], &[5, 2, 2, 0, 5, 1, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 187], &[4, 1, 0, 80, 1, 2, 3, 4, 0]];
        let dictionary: &[&[u8]] = &[&[5], &[5, 1, 0], &[5, 255], &[0], &[1], &[3], &[4], &[255], &[3, 0], &[3, 255]];
        crate::fuzz::run("socks handshakes", seeds, dictionary, |input| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let (mut near, mut far) = tokio::io::duplex(64 * 1024);
                far.write_all(input).await.unwrap();
                far.shutdown().await.unwrap();
                let result = tokio::time::timeout(Duration::from_secs(2), socks_handshake(&mut near)).await.expect("the handshake ends");
                drop(near);
                let mut written = vec![];
                far.read_to_end(&mut written).await.unwrap();
                assert!(written.is_empty() || written == [5, 0] || written == [5, 0xff], "replied {written:?}");
                if let Ok(request) = result {
                    assert!(input.len() >= 10, "a request from {} bytes", input.len());
                    assert_eq!(input[0], 5);
                    assert!(request.host.len() <= 255 * 3, "a {}-byte host from one length byte", request.host.len());
                }
            });
        });
    }
}
