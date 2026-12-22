//! Output throughput over SSH, end to end: an in-process SSH server prints colored log lines as
//! fast as the client takes them, through the real Session path (`session::ssh::spawn`: russh,
//! decryption, the parser and the grid with a full Scrollback), while a stand-in for the UI
//! copies the screen once per frame the way the terminal view does.
//!
//! Ignored by default. Run it with an optimized build:
//!
//! ```text
//! cargo test --release --test throughput -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `KOMANDO_THROUGHPUT_LINES` sets the number of lines (default 1,000,000) and
//! `KOMANDO_THROUGHPUT_RUNS` the number of runs (default 3).

use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use futures::StreamExt;
use russh::server::{self, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::sync::Mutex;

use komando::session::{EventProxy, GridSize, Prompt, SessionEvent, Status, new_term};
use komando::theme::TerminalPalette;

#[path = "support/delay_proxy.rs"]
mod delay_proxy;
#[path = "support/log_line.rs"]
mod log_line;
#[path = "support/ssh_server.rs"]
mod ssh_server;

use delay_proxy::DelayProxy;
use log_line::{log_blocks, log_line, without_colors};

/// The last line's text as the terminal shows it.
fn plain_line(i: u64) -> String {
    let mut bytes = Vec::new();
    log_line(i, &mut bytes);
    let mut text = String::new();
    let mut chars = std::str::from_utf8(&bytes).unwrap().chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c == 'm' {
                    break;
                }
            }
        } else if c != '\r' && c != '\n' {
            text.push(c);
        }
    }
    text.trim_end().to_string()
}

/// Prints `lines` log lines to each shell, except for the user `quiet`, whose shell echoes
/// what is typed, like a shell at its prompt, and the user `interrupt`, whose shell prints until
/// Ctrl+C is typed and then ends. Over SFTP it offers one file, `/big.bin`, of
/// `file_size` bytes, made up as it is read.
#[derive(Clone)]
struct LogServer {
    lines: u64,
    file_size: u64,
    /// How long a Jump Host's connection onwards takes to open: a TCP connect's round trip
    /// across the link to the next server, which [`DelayProxy`] can't delay itself.
    connect_delay: Duration,
    user: String,
    channels: Arc<Mutex<std::collections::HashMap<ChannelId, Channel<Msg>>>>,
    /// Ctrl+C arrived.
    interrupted: Arc<std::sync::atomic::AtomicBool>,
}

impl LogServer {
    fn new(lines: u64, file_size: u64) -> Self {
        Self { lines, file_size, connect_delay: Duration::ZERO, user: String::new(), channels: Arc::default(), interrupted: Arc::default() }
    }
}

impl server::Server for LogServer {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        Self { connect_delay: self.connect_delay, ..Self::new(self.lines, self.file_size) }
    }
}

impl server::Handler for LogServer {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, _: &str) -> Result<server::Auth, Self::Error> {
        self.user = user.to_string();
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    /// A Jump Host's tunnel: the channel is piped to a TCP connection to `host:port`, as
    /// OpenSSH's sshd does for `ssh -J`.
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let host = host.to_string();
        let connect_delay = self.connect_delay;
        // Connecting off the session's own task, which must keep serving its other channels.
        tokio::spawn(async move {
            tokio::time::sleep(connect_delay).await;
            let Some(mut tcp) = forward_to(&host, port as u16).await else {
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
                return;
            };
            reply.accept().await;
            let mut stream = channel.into_stream();
            // sshd reads up to a packet's worth from the socket at a time.
            let _ = tokio::io::copy_bidirectional_with_sizes(&mut stream, &mut tcp, 64 * 1024, 64 * 1024).await;
        });
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        let channel = self.channels.lock().await.remove(&id);
        match channel {
            Some(channel) if name == "sftp" => {
                session.channel_success(id)?;
                russh_sftp::server::run(channel.into_stream(), BigFile::new(self.file_size)).await;
            }
            _ => session.channel_failure(id)?,
        }
        Ok(())
    }

    /// Typed input, also handed to the channel (which only the `quiet` shell reads).
    async fn data(&mut self, _: ChannelId, data: &[u8], _: &mut Session) -> Result<(), Self::Error> {
        if data.contains(&0x03) {
            self.interrupted.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    }

    /// Komando asks `id` when SFTP opens.
    async fn exec_request(&mut self, id: ChannelId, _: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(id)?;
        if let Some(channel) = self.channels.lock().await.remove(&id) {
            tokio::spawn(async move {
                let _ = channel.data(&b"uid=1000(bench) gid=1000(bench) groups=1000(bench)\n"[..]).await;
                let _ = channel.exit_status(0).await;
                let _ = channel.eof().await;
                let _ = channel.close().await;
            });
        }
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let Some(mut channel) = self.channels.lock().await.remove(&channel) else { return Ok(()) };
        if self.user == "flood" {
            flood(channel);
            return Ok(());
        }
        if self.user == "quiet" {
            tokio::spawn(async move {
                while let Some(msg) = channel.wait().await {
                    if let russh::ChannelMsg::Data { data } = msg
                        && channel.data(&data[..]).await.is_err()
                    {
                        return;
                    }
                }
            });
            return Ok(());
        }
        let (lines, interrupted) = match self.user.as_str() {
            "interrupt" => (u64::MAX, Some(self.interrupted.clone())),
            _ => (self.lines, None),
        };
        // What the client sends on the channel (window adjustments among it) is queued for the
        // channel, a hundred messages at most; once that queue is full, the server takes nothing
        // more from the client, its window adjustments included, and the output stops for good.
        // A real server reads its channels; so does this one.
        let (mut read, channel) = channel.split();
        tokio::spawn(async move { while read.wait().await.is_some() {} });
        // Rendered before the shell is timed: formatting a line takes the server longer than the
        // client takes to receive and show it, so the runs would time the server.
        let rendered = (interrupted.is_none() && lines <= RENDERED_LINES).then(|| rendered(lines, self.user == "plain"));
        tokio::spawn(async move {
            if let Some(blocks) = rendered {
                for block in blocks.iter() {
                    if channel.data(&block[..]).await.is_err() {
                        return;
                    }
                }
                let _ = channel.exit_status(0).await;
                let _ = channel.eof().await;
                let _ = channel.close().await;
                return;
            }
            for block in log_blocks(lines) {
                if channel.data(&block[..]).await.is_err() {
                    return;
                }
                if interrupted.as_ref().is_some_and(|stop| stop.load(std::sync::atomic::Ordering::Relaxed)) {
                    let _ = channel.data(&b"^C\r\n"[..]).await;
                    break;
                }
            }
            let _ = channel.exit_status(0).await;
            let _ = channel.eof().await;
            let _ = channel.close().await;
        });
        Ok(())
    }
}

/// The most log lines kept rendered: about 1 GB.
const RENDERED_LINES: u64 = 10_000_000;

type Blocks = Arc<Vec<Vec<u8>>>;

/// Log lines `0..lines` in blocks, colored or `plain`, rendered once and kept for later runs.
fn rendered(lines: u64, plain: bool) -> Blocks {
    static RENDERED: std::sync::Mutex<Vec<((u64, bool), Blocks)>> = std::sync::Mutex::new(Vec::new());
    let mut kept = RENDERED.lock().unwrap();
    if let Some((_, blocks)) = kept.iter().find(|(of, _)| *of == (lines, plain)) {
        return blocks.clone();
    }
    let blocks = log_blocks(lines).map(|block| if plain { without_colors(&block) } else { block });
    let blocks = Arc::new(blocks.collect::<Vec<_>>());
    kept.push(((lines, plain), blocks.clone()));
    blocks
}

/// A Jump Host's connection onwards. Its receive buffer is enlarged the way Linux grows one
/// on its own (up to 6 MB by default), so the jump host's side isn't held back by Windows'
/// small default, which a real jump host doesn't have.
async fn forward_to(host: &str, port: u16) -> Option<tokio::net::TcpStream> {
    let addr = tokio::net::lookup_host((host, port)).await.ok()?.next()?;
    let socket = if addr.is_ipv4() { tokio::net::TcpSocket::new_v4() } else { tokio::net::TcpSocket::new_v6() }.ok()?;
    socket.set_recv_buffer_size(6 * 1024 * 1024).ok()?;
    let stream = socket.connect(addr).await.ok()?;
    stream.set_nodelay(true).ok()?;
    Some(stream)
}

/// Start the server on its own runtime (a separate program in real use) and return its port.
fn start_server(lines: u64, threads: usize) -> (u16, tokio::runtime::Runtime) {
    start_server_with_file(lines, 0, threads)
}

fn start_server_with_file(lines: u64, file_size: u64, threads: usize) -> (u16, tokio::runtime::Runtime) {
    start(LogServer::new(lines, file_size), threads)
}

/// A server that only serves as a Jump Host, whose connections onwards take `connect_delay`.
fn start_jump_server(connect_delay: Duration) -> (u16, tokio::runtime::Runtime) {
    start(LogServer { connect_delay, ..LogServer::new(0, 0) }, 2)
}

fn start(server: LogServer, threads: usize) -> (u16, tokio::runtime::Runtime) {
    ssh_server::start(server, ssh_server::benchmark_config(), threads)
}

/// What was uploaded to the benchmark server, by path: how far the writes to each file reached.
/// Uploads go to `/up`; their contents are counted and dropped.
fn uploaded() -> &'static std::sync::Mutex<std::collections::HashMap<String, u64>> {
    static UPLOADED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, u64>>> = std::sync::OnceLock::new();
    UPLOADED.get_or_init(Default::default)
}

/// The SFTP side of [`LogServer`]: `/big.bin`, and `/many`, a folder of [`MANY_FILES`] files of
/// [`MANY_SIZE`] bytes. Contents are made up as they are read. Takes uploads to `/up` too.
struct BigFile {
    size: u64,
    /// Folder listings already sent, by handle.
    listed: std::collections::HashSet<String>,
}

const MANY_FILES: usize = 300;
const MANY_SIZE: u64 = 64 * 1024;

impl BigFile {
    fn new(size: u64) -> Self {
        Self { size, listed: Default::default() }
    }

    fn attrs(&self, path: &str) -> Result<russh_sftp::protocol::FileAttributes, russh_sftp::protocol::StatusCode> {
        let (size, permissions) = match path {
            "/big.bin" => (self.size, 0o100644),
            "/many" => (0, 0o040755),
            _ if path.starts_with("/many/") => (MANY_SIZE, 0o100644),
            _ => match uploaded().lock().unwrap().get(path) {
                Some(&size) => (size, 0o100644),
                None => return Err(russh_sftp::protocol::StatusCode::NoSuchFile),
            },
        };
        Ok(russh_sftp::protocol::FileAttributes { size: Some(size), permissions: Some(permissions), ..Default::default() })
    }

    fn ok(id: u32) -> russh_sftp::protocol::Status {
        russh_sftp::protocol::Status {
            id,
            status_code: russh_sftp::protocol::StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        }
    }
}

/// The path or name this server made a handle from (handles are opaque bytes to SFTP).
fn text(handle: &russh_sftp::protocol::SftpHandle) -> String {
    String::from_utf8_lossy(handle.as_bytes()).into_owned()
}

impl russh_sftp::server::Handler for BigFile {
    type Error = russh_sftp::protocol::StatusCode;

    fn unimplemented(&self) -> Self::Error {
        russh_sftp::protocol::StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, _: String) -> Result<russh_sftp::protocol::Name, Self::Error> {
        Ok(russh_sftp::protocol::Name { id, files: vec![russh_sftp::protocol::File::dummy("/")] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
        Ok(russh_sftp::protocol::Attrs { id, attrs: self.attrs(&path)? })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
        Ok(russh_sftp::protocol::Attrs { id, attrs: self.attrs(&path)? })
    }

    async fn fstat(&mut self, id: u32, handle: russh_sftp::protocol::SftpHandle) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
        let handle = text(&handle);
        Ok(russh_sftp::protocol::Attrs { id, attrs: self.attrs(&handle)? })
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: russh_sftp::protocol::OpenFlags,
        _: russh_sftp::protocol::FileAttributes,
    ) -> Result<russh_sftp::protocol::Handle, Self::Error> {
        if flags.contains(russh_sftp::protocol::OpenFlags::WRITE) {
            if !path.starts_with("/up/") {
                return Err(russh_sftp::protocol::StatusCode::PermissionDenied);
            }
            uploaded().lock().unwrap().insert(path.clone(), 0);
        } else {
            self.attrs(&path)?;
        }
        Ok(russh_sftp::protocol::Handle { id, handle: path.into() })
    }

    async fn write(&mut self, id: u32, handle: russh_sftp::protocol::SftpHandle, offset: u64, data: Vec<u8>) -> Result<russh_sftp::protocol::Status, Self::Error> {
        let handle = text(&handle);
        let mut uploaded = uploaded().lock().unwrap();
        let size = uploaded.get_mut(&handle).ok_or(russh_sftp::protocol::StatusCode::Failure)?;
        *size = (*size).max(offset + data.len() as u64);
        Ok(Self::ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: String, _: russh_sftp::protocol::FileAttributes) -> Result<russh_sftp::protocol::Status, Self::Error> {
        if !path.starts_with("/up/") {
            return Err(russh_sftp::protocol::StatusCode::PermissionDenied);
        }
        Ok(Self::ok(id))
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<russh_sftp::protocol::Status, Self::Error> {
        let mut uploaded = uploaded().lock().unwrap();
        let moved: Vec<String> =
            uploaded.keys().filter(|path| **path == from || path.starts_with(&format!("{from}/"))).cloned().collect();
        for path in moved {
            let size = uploaded.remove(&path).expect("listed");
            uploaded.insert(format!("{to}{}", &path[from.len()..]), size);
        }
        Ok(Self::ok(id))
    }

    async fn read(&mut self, id: u32, handle: russh_sftp::protocol::SftpHandle, offset: u64, len: u32) -> Result<russh_sftp::protocol::Data, Self::Error> {
        let handle = text(&handle);
        let size = self.attrs(&handle)?.size.unwrap_or(0);
        if offset >= size {
            return Err(russh_sftp::protocol::StatusCode::Eof);
        }
        let len = (len as u64).min(size - offset) as usize;
        Ok(russh_sftp::protocol::Data { id, data: (0..len).map(|i| (offset as usize + i) as u8).collect() })
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Handle, Self::Error> {
        if path.trim_end_matches('/') != "/many" {
            return Err(russh_sftp::protocol::StatusCode::NoSuchFile);
        }
        let handle = format!("dir {id}");
        self.listed.remove(&handle);
        Ok(russh_sftp::protocol::Handle { id, handle: handle.into() })
    }

    async fn readdir(&mut self, id: u32, handle: russh_sftp::protocol::SftpHandle) -> Result<russh_sftp::protocol::Name, Self::Error> {
        let handle = text(&handle);
        if !self.listed.insert(handle) {
            return Err(russh_sftp::protocol::StatusCode::Eof);
        }
        let files = (0..MANY_FILES)
            .map(|i| {
                let name = format!("file{i:03}.log");
                let attrs = self.attrs(&format!("/many/{name}")).expect("a file of the folder");
                russh_sftp::protocol::File::new(name, attrs)
            })
            .collect();
        Ok(russh_sftp::protocol::Name { id, files })
    }

    async fn close(&mut self, id: u32, handle: russh_sftp::protocol::SftpHandle) -> Result<russh_sftp::protocol::Status, Self::Error> {
        let handle = text(&handle);
        self.listed.remove(&handle);
        Ok(Self::ok(id))
    }
}

struct Run {
    elapsed: Duration,
    bytes: u64,
    frames: u32,
}

/// The drawing half of a stand-in for the UI: per Wakeup, it waits for the next frame and copies
/// the screen the way the terminal view does. On a thread of its own, so that waiting for a
/// frame doesn't delay noticing that the Session ended.
struct Screen {
    wake: std::sync::mpsc::Sender<()>,
    thread: std::thread::JoinHandle<u32>,
}

impl Screen {
    fn new(term: &komando::session::SharedTerm, proxy: &EventProxy) -> Self {
        let (wake, woken) = std::sync::mpsc::channel();
        let (term, proxy) = (term.clone(), proxy.clone());
        let thread = std::thread::spawn(move || {
            let mut frames = 0;
            while woken.recv().is_ok() {
                std::thread::sleep(Duration::from_micros(16_667));
                proxy.clear_dirty();
                frames += 1;
                let term = term.lock();
                let mut cells = 0usize;
                for indexed in term.renderable_content().display_iter {
                    cells += indexed.cell.c as usize & 1;
                }
                std::hint::black_box(cells);
            }
            frames
        });
        Self { wake, thread }
    }

    fn wake(&self) {
        let _ = self.wake.send(());
    }

    /// Stop, and how many frames were drawn.
    fn frames(self) -> u32 {
        drop(self.wake);
        self.thread.join().unwrap()
    }
}

/// A Session's way to the benchmark servers listening on `ports`: Jump Hosts first, the server
/// with the shell last, all on this machine. Each signs in as `user` with any password.
fn bench_target(ports: &[u16], user: &str, known_hosts: &std::path::Path) -> komando::session::ssh::Target {
    let hops = ports
        .iter()
        .enumerate()
        .map(|(index, &port)| komando::session::ssh::Hop {
            name: if index + 1 == ports.len() { "bench".into() } else { format!("jump{}", index + 1) },
            address: "127.0.0.1".into(),
            port,
            user: Some(if index + 1 == ports.len() { user.into() } else { "jump".into() }),
            secret: Some(komando::vault::Secret::Password { password: "bench".into() }),
        })
        .collect();
    komando::session::ssh::Target { hops, known_hosts: known_hosts.to_path_buf(), forwards: vec![], ..Default::default() }
}

fn run_once(ports: &[u16], lines: u64, known_hosts: &std::path::Path, external: bool) -> Run {
    run_as("bench", ports, lines, known_hosts, external)
}

/// [`run_once`], signed in as `user`: "plain" gets the log lines without their colors.
fn run_as(user: &str, ports: &[u16], lines: u64, known_hosts: &std::path::Path, external: bool) -> Run {
    if !external && lines <= RENDERED_LINES {
        rendered(lines, user == "plain");
    }
    // A 1600 x 1000 pixel window with Cascadia Mono at 13 px: about 177 x 42 cells.
    let size = GridSize { cols: 177, rows: 42, cell_width: 9, cell_height: 17 };
    let (tx, mut events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    proxy.set_palette(&TerminalPalette::dark());
    proxy.set_size(size);
    let term = new_term(size, 100_000, proxy.clone());
    let target = bench_target(ports, user, known_hosts);
    let sink = komando::session::ssh::spawn(target, size, term.clone(), proxy.clone());

    // The UI: answer prompts, and per Wakeup, wait for the next frame and copy the screen.
    let screen = Screen::new(&term, &proxy);
    let mut started = None;
    let elapsed = futures::executor::block_on(async {
        while let Some(event) = events.next().await {
            match event {
                SessionEvent::Prompt(Prompt::HostKey { reply, .. }) => {
                    let _ = reply.send(true);
                }
                SessionEvent::Status(Status::Connected) => started = Some(Instant::now()),
                SessionEvent::Status(Status::Disconnected(reason)) => {
                    let started = started.unwrap_or_else(|| panic!("never connected: {reason}"));
                    return started.elapsed();
                }
                SessionEvent::Wakeup => screen.wake(),
                _ => {}
            }
        }
        panic!("the session ended without a status");
    });
    let frames = screen.frames();
    sink.close();

    if external {
        return Run { elapsed, bytes: 0, frames };
    }
    // Every line arrived, in order, ending with the last one.
    let term = term.lock();
    let grid = term.grid();
    let cursor = grid.cursor.point.line.0;
    let row = |line: i32| {
        let row = &grid[Line(line)];
        (0..grid.columns()).map(|col| row[Column(col)].c).collect::<String>().trim_end().to_string()
    };
    // Below the output, the two lines a Session writes when its shell ends ("Disconnected: …"
    // and "Press Enter to reconnect").
    let notice = 2;
    assert!(row(cursor - 1).contains("Press Enter to reconnect"), "{:?}", row(cursor - 1));
    assert_eq!(row(cursor - 1 - notice), plain_line(lines - 1));
    assert_eq!(row(cursor - 2 - notice), plain_line(lines - 2));
    assert_eq!(grid.history_size(), (lines as usize + 1 + notice as usize).saturating_sub(size.rows as usize).min(100_000));

    let mut bytes = Vec::new();
    let mut total = 0;
    for i in 0..lines {
        bytes.clear();
        log_line(i, &mut bytes);
        total += if user == "plain" { without_colors(&bytes).len() } else { bytes.len() } as u64;
    }
    Run { elapsed, bytes: total, frames }
}

#[test]
#[ignore]
fn throughput_colored_log_lines_over_ssh() {
    let lines: u64 = std::env::var("KOMANDO_THROUGHPUT_LINES").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000_000);
    let runs: usize = std::env::var("KOMANDO_THROUGHPUT_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    // `KOMANDO_THROUGHPUT_PORT`: use a server that is already running there instead, which
    // reports its own timings (the run here lasts until it closes the shell).
    let external: Option<u16> = std::env::var("KOMANDO_THROUGHPUT_PORT").ok().and_then(|v| v.parse().ok());
    let (port, _server) = match external {
        Some(port) => (port, None),
        None => {
            let (port, server) = start_server(lines, 2);
            (port, Some(server))
        }
    };
    let dir = std::env::temp_dir().join(format!("komando-throughput-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let known_hosts = dir.join("known_hosts");

    let users: &[&str] = if external.is_some() { &["bench"] } else { &["bench", "plain"] };
    for user in users {
        let mut times = Vec::new();
        for run in 1..=runs {
            let result = run_as(user, &[port], lines, &known_hosts, external.is_some());
            let secs = result.elapsed.as_secs_f64();
            eprintln!(
                "{user} run {run}: {lines} lines, {:.1} MB in {secs:.3} s = {:.1} MB/s, {} frames",
                result.bytes as f64 / 1e6,
                result.bytes as f64 / 1e6 / secs,
                result.frames,
            );
            times.push(secs);
        }
        times.sort_by(f64::total_cmp);
        eprintln!("{user} median {:.3} s", times[times.len() / 2]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// How fast Komando itself takes SSH output in: the server has encrypted all of it before the
/// clock starts, and it arrives as fast as the socket takes it. In
/// `throughput_colored_log_lines_over_ssh` the server's own encryption is about as slow as
/// everything the client does.
#[test]
#[ignore]
fn throughput_receiving_encrypted_output() {
    let lines: u64 = std::env::var("KOMANDO_THROUGHPUT_LINES").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000_000);
    let runs: usize = std::env::var("KOMANDO_THROUGHPUT_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    // The server can only send ahead what the window allows.
    *komando::session::ssh::FIXED_WINDOW.lock().unwrap() = Some((1 << 30, true));
    let (dir, known_hosts) = bench_dir("receiving");
    let (port, _server) = start_server(lines, 2);
    for user in ["bench", "plain"] {
        let bytes: usize = rendered(lines, user == "plain").iter().map(Vec::len).sum();
        let mut times: Vec<f64> = (0..runs).map(|_| receive_held(user, port, bytes, &known_hosts).as_secs_f64()).collect();
        times.sort_by(f64::total_cmp);
        eprintln!(
            "{user}: {lines} lines, {:.1} MB, median {:.4} s = {:.0} MB/s (best {:.4}, worst {:.4})",
            bytes as f64 / 1e6,
            times[runs / 2],
            bytes as f64 / 1e6 / times[runs / 2],
            times[0],
            times[runs - 1],
        );
    }
    *komando::session::ssh::FIXED_WINDOW.lock().unwrap() = None;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Connect through a relay that keeps what the server sends once the shell is open, until it has
/// all `bytes` of the output, and time the rest: from the relay letting go to the Session's end.
fn receive_held(user: &str, port: u16, bytes: usize, known_hosts: &std::path::Path) -> Duration {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = listener.local_addr().unwrap().port();
    let (released, release) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        let mut client = listener.accept().unwrap().0;
        let mut server = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_nodelay(true).unwrap();
        server.set_nodelay(true).unwrap();
        let (mut from, mut to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut from, &mut to);
            let _ = to.shutdown(Shutdown::Write);
        });
        // The key exchange and signing in are far smaller than any output here: what comes in
        // reads this large is the output.
        let mut buffer = vec![0; 256 * 1024];
        let mut held = Vec::with_capacity(bytes + bytes / 100);
        while held.len() < bytes {
            let read = server.read(&mut buffer).unwrap();
            assert!(read > 0, "the server hung up early");
            if held.is_empty() && read < 8 * 1024 {
                client.write_all(&buffer[..read]).unwrap();
            } else {
                held.extend_from_slice(&buffer[..read]);
            }
        }
        // The end of the output and the shell's exit.
        server.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        while let Ok(read @ 1..) = server.read(&mut buffer) {
            held.extend_from_slice(&buffer[..read]);
        }
        released.send(Instant::now()).unwrap();
        for piece in held.chunks(32 * 1024) {
            client.write_all(piece).unwrap();
        }
        server.set_read_timeout(None).unwrap();
        let _ = std::io::copy(&mut server, &mut client);
    });

    let mut session = connect(&[relay], user, known_hosts);
    let screen = Screen::new(&session.term, &session.proxy);
    loop {
        match session.next() {
            Some(SessionEvent::Wakeup) => screen.wake(),
            Some(SessionEvent::Status(Status::Disconnected(reason))) => {
                let ended = Instant::now();
                assert_eq!(reason, "Connection closed.");
                session.sink.close();
                pump.join().unwrap();
                screen.frames();
                return ended - release.recv().unwrap();
            }
            Some(_) => {}
            None => std::thread::yield_now(),
        }
    }
}

/// Where parsing time goes: the same output fed straight into a terminal, no SSH.
#[test]
#[ignore]
fn throughput_parser_only() {
    let lines: u64 = std::env::var("KOMANDO_THROUGHPUT_LINES").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000_000);
    let mut data = Vec::new();
    for i in 0..lines {
        log_line(i, &mut data);
    }
    let chunks: Vec<&[u8]> = data.chunks(32 * 1024).collect();
    for scrollback in [100_000, 10_000, 0] {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 177, rows: 42, cell_width: 9, cell_height: 17 };
        let term = new_term(size, scrollback, proxy.clone());
        let mut output = komando::session::ssh::Output::default();
        let start = Instant::now();
        for chunk in &chunks {
            output.feed(&term, &proxy, chunk);
            proxy.clear_dirty();
        }
        let secs = start.elapsed().as_secs_f64();
        eprintln!("scrollback {scrollback:>6}: {:.3} s = {:.1} MB/s", secs, data.len() as f64 / 1e6 / secs);
        // The same again into the Scrollback the first pass filled, as a Session that has been
        // printing for a while: every line reuses the oldest row.
        if scrollback > 0 {
            let start = Instant::now();
            for chunk in &chunks {
                output.feed(&term, &proxy, chunk);
                proxy.clear_dirty();
            }
            let secs = start.elapsed().as_secs_f64();
            eprintln!("  already full     : {:.3} s = {:.1} MB/s", secs, data.len() as f64 / 1e6 / secs);
            // Once more after the rows were trimmed, as when output pauses: a trimmed row
            // recycled has to be stored in full again.
            let start = Instant::now();
            komando::session::trim_scrollback(&term, &std::sync::atomic::AtomicBool::new(false));
            let trimmed = start.elapsed().as_secs_f64();
            let start = Instant::now();
            for chunk in &chunks {
                output.feed(&term, &proxy, chunk);
                proxy.clear_dirty();
            }
            let secs = start.elapsed().as_secs_f64();
            eprintln!(
                "  trimmed ({:.0} ms) : {:.3} s = {:.1} MB/s",
                trimmed * 1e3,
                secs,
                data.len() as f64 / 1e6 / secs
            );
        }
    }

    // The same log lines with the message in other scripts, at a Scrollback of 10,000 lines.
    let text = String::from_utf8(data).unwrap();
    let scripts = [
        ("colored", "", ""),
        ("plain", "", ""),
        ("accented", "GET /api/items/", "Größe prüfen: Bestätigung für Einträge "),
        ("cyrillic", "GET /api/items/", "ЗАПРОС /апи/товары/ обработан "),
        ("cjk", "GET /api/items/", "获取 /接口/项目/ 已完成 "),
    ];
    for (name, from, to) in scripts {
        let data = match name {
            "colored" => text.clone().into_bytes(),
            "plain" => without_colors(text.as_bytes()),
            _ => text.replace(from, to).into_bytes(),
        };
        let chunks: Vec<&[u8]> = data.chunks(32 * 1024).collect();
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 177, rows: 42, cell_width: 9, cell_height: 17 };
        let term = new_term(size, 10_000, proxy.clone());
        let mut output = komando::session::ssh::Output::default();
        let start = Instant::now();
        for chunk in &chunks {
            output.feed(&term, &proxy, chunk);
            proxy.clear_dirty();
        }
        let secs = start.elapsed().as_secs_f64();
        eprintln!("{name:<16}: {:.3} s = {:.1} MB/s", secs, data.len() as f64 / 1e6 / secs);
    }
}

/// A Session to the benchmark server as `user`, at the size of a 1600 x 1000 pixel window.
struct Bench {
    term: komando::session::SharedTerm,
    proxy: EventProxy,
    sink: komando::session::InputSink,
    events: futures::channel::mpsc::UnboundedReceiver<SessionEvent>,
}

fn connect(ports: &[u16], user: &str, known_hosts: &std::path::Path) -> Bench {
    let size = GridSize { cols: 177, rows: 42, cell_width: 9, cell_height: 17 };
    let (tx, events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    proxy.set_palette(&TerminalPalette::dark());
    proxy.set_size(size);
    let term = new_term(size, 100_000, proxy.clone());
    let target = bench_target(ports, user, known_hosts);
    let sink = komando::session::ssh::spawn(target, size, term.clone(), proxy.clone());
    Bench { term, proxy, sink, events }
}

impl Bench {
    /// The next event, if one is waiting. Host Key prompts are answered on the way.
    fn next(&mut self) -> Option<SessionEvent> {
        loop {
            match self.events.try_recv() {
                Ok(SessionEvent::Prompt(Prompt::HostKey { reply, .. })) => {
                    let _ = reply.send(true);
                }
                Ok(event) => return Some(event),
                Err(futures::channel::mpsc::TryRecvError::Closed) => panic!("the session ended without a status"),
                Err(futures::channel::mpsc::TryRecvError::Empty) => return None,
            }
        }
    }

    fn wait_connected(&mut self) {
        let start = Instant::now();
        loop {
            match self.next() {
                Some(SessionEvent::Status(Status::Connected)) => return,
                Some(SessionEvent::Status(Status::Disconnected(reason))) => panic!("{reason}"),
                Some(SessionEvent::Wakeup) => self.proxy.clear_dirty(),
                Some(_) => {}
                None => std::thread::yield_now(),
            }
            assert!(start.elapsed() < Duration::from_secs(10), "connecting timed out");
        }
    }

    /// Type a key and wait until its echo has been parsed into the grid.
    fn echo(&mut self) -> Duration {
        let start = Instant::now();
        self.sink.write(b"a".to_vec());
        loop {
            match self.next() {
                Some(SessionEvent::Wakeup) => {
                    self.proxy.clear_dirty();
                    return start.elapsed();
                }
                Some(SessionEvent::Status(Status::Disconnected(reason))) => panic!("{reason}"),
                _ => std::thread::yield_now(),
            }
        }
    }
}

fn percentiles(mut samples: Vec<Duration>) -> String {
    if samples.is_empty() {
        return "no keys: it ended too soon to type".into();
    }
    samples.sort();
    let at = |p: f64| samples[((samples.len() - 1) as f64 * p) as usize].as_secs_f64() * 1000.0;
    format!("median {:.2} ms, p95 {:.2} ms, max {:.2} ms ({} keys)", at(0.5), at(0.95), at(1.0), samples.len())
}

/// Several Sessions printing logs at once, the way an engineer watches a few deploys, while
/// another Session sits at a prompt: how long all the output takes, and how long a key typed in
/// the quiet Session takes to show.
///
/// `KOMANDO_THROUGHPUT_SESSIONS` sets the number of busy Sessions (default 8) and
/// `KOMANDO_THROUGHPUT_LINES` the lines each prints (default 500,000).
#[test]
#[ignore]
fn throughput_many_sessions_and_typing() {
    let sessions: usize = std::env::var("KOMANDO_THROUGHPUT_SESSIONS").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
    let lines: u64 = std::env::var("KOMANDO_THROUGHPUT_LINES").ok().and_then(|v| v.parse().ok()).unwrap_or(500_000);
    // Enough server threads that the server is not what limits the busy Sessions.
    let (port, _server) = start_server(lines, 8);
    let dir = std::env::temp_dir().join(format!("komando-throughput-many-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let known_hosts = dir.join("known_hosts");
    flood_and_type(&[port], sessions, lines, &known_hosts).print("");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What [`flood_and_type`] measured.
struct Flood {
    sessions: usize,
    lines: u64,
    bytes_each: u64,
    /// From the first busy Session connecting to the last one ending.
    total: f64,
    /// Each busy Session's time, shortest first.
    each: Vec<f64>,
    idle: Vec<Duration>,
    busy: Vec<Duration>,
}

impl Flood {
    fn print(self, label: &str) {
        let Flood { sessions, lines, bytes_each, total, each, idle, busy } = self;
        eprintln!(
            "{label}{sessions} busy Sessions x {lines} lines ({:.1} MB each): all done in {total:.3} s = {:.1} MB/s together; each took {:.3}-{:.3} s",
            bytes_each as f64 / 1e6,
            (bytes_each * sessions as u64) as f64 / 1e6 / total,
            each[0],
            each[each.len() - 1],
        );
        eprintln!("{label}typing, idle:        {}", percentiles(idle));
        eprintln!("{label}typing, while busy:  {}", percentiles(busy));
    }
}

/// `sessions` Sessions printing `lines` lines each and a quiet one typed in, all along the way
/// `ports` (see [`bench_target`]).
fn flood_and_type(ports: &[u16], sessions: usize, lines: u64, known_hosts: &std::path::Path) -> Flood {
    // The quiet Session first, which also trusts the servers' keys for the others.
    let mut quiet = connect(ports, "quiet", known_hosts);
    quiet.wait_connected();
    let idle: Vec<Duration> = (0..50)
        .map(|_| {
            let latency = quiet.echo();
            std::thread::sleep(Duration::from_millis(5));
            latency
        })
        .collect();

    let mut bytes_each = 0u64;
    let mut block = Vec::new();
    for i in 0..lines {
        log_line(i, &mut block);
        bytes_each += block.len() as u64;
        block.clear();
    }

    // The busy Sessions, each with a UI stand-in that re-arms Wakeups once per frame. Only the
    // first copies its screen, as only the Session in front is drawn.
    let remaining = Arc::new(std::sync::atomic::AtomicUsize::new(sessions));
    let start = Instant::now();
    let workers: Vec<_> = (0..sessions)
        .map(|index| {
            let remaining = remaining.clone();
            let mut bench = connect(ports, "busy", known_hosts);
            std::thread::spawn(move || {
                let mut connected_at = None;
                loop {
                    match bench.next() {
                        Some(SessionEvent::Status(Status::Connected)) => connected_at = Some(Instant::now()),
                        Some(SessionEvent::Status(Status::Disconnected(reason))) => {
                            remaining.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                            let connected_at = connected_at.unwrap_or_else(|| panic!("never connected: {reason}"));
                            bench.sink.close();
                            return (connected_at, Instant::now());
                        }
                        Some(SessionEvent::Wakeup) => {
                            std::thread::sleep(Duration::from_millis(16));
                            bench.proxy.clear_dirty();
                            if index == 0 {
                                let term = bench.term.lock();
                                let mut cells = 0usize;
                                for indexed in term.renderable_content().display_iter {
                                    cells += indexed.cell.c as usize & 1;
                                }
                                std::hint::black_box(cells);
                            }
                        }
                        Some(_) => {}
                        None => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
            })
        })
        .collect();

    // Type in the quiet Session while the others print, about 30 keys a second.
    let mut busy = Vec::new();
    while remaining.load(std::sync::atomic::Ordering::Relaxed) > 0 {
        if start.elapsed() > Duration::from_millis(300) {
            busy.push(quiet.echo());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let ends: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    let first_start = ends.iter().map(|e| e.0).min().unwrap();
    let last_end = ends.iter().map(|e| e.1).max().unwrap();
    let total = (last_end - first_start).as_secs_f64();
    let mut each: Vec<f64> = ends.iter().map(|e| (e.1 - e.0).as_secs_f64()).collect();
    each.sort_by(f64::total_cmp);
    quiet.sink.close();
    Flood { sessions, lines, bytes_each, total, each, idle, busy }
}

/// Type about 20 keys a second in `session` until `done`, from a moment after it starts:
/// how long each took to show.
fn type_until(session: &mut Bench, done: &std::sync::atomic::AtomicBool) -> Vec<Duration> {
    let start = Instant::now();
    let mut latencies = Vec::new();
    while !done.load(std::sync::atomic::Ordering::Relaxed) {
        if start.elapsed() > Duration::from_millis(300) {
            latencies.push(session.echo());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    latencies
}

/// Ctrl+C typed in a Session printing as fast as it can, along the way `ports`: how long until
/// the output stops. What the server already sent, up to the SSH window, still has to arrive
/// and be shown first.
fn interrupt(ports: &[u16], known_hosts: &std::path::Path) -> Duration {
    let mut bench = connect(ports, "interrupt", known_hosts);
    bench.wait_connected();
    let mut typed = None;
    let start = Instant::now();
    loop {
        // Long enough for the window to fill, even on a slow link.
        if typed.is_none() && start.elapsed() > Duration::from_secs(3) {
            bench.sink.write(vec![0x03]);
            typed = Some(Instant::now());
        }
        match bench.next() {
            Some(SessionEvent::Status(Status::Disconnected(reason))) => {
                let typed = typed.unwrap_or_else(|| panic!("the shell ended before Ctrl+C: {reason}"));
                bench.sink.close();
                return typed.elapsed();
            }
            Some(SessionEvent::Wakeup) => {
                std::thread::sleep(Duration::from_millis(16));
                bench.proxy.clear_dirty();
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

/// Typing in a Session while a large file downloads, then uploads, over SFTP on the same
/// connection: how long a key takes to show, and how fast the transfer goes. Directly, and
/// through a link with latency and limited bandwidth, where the transfer's data queues up ahead
/// of the key (uploads) or its echo (downloads). Then a folder of small files each way.
///
/// `KOMANDO_THROUGHPUT_SFTP_MB` sets the file size for the direct run (default 512 MB).
#[test]
#[ignore]
fn throughput_typing_during_sftp_transfers() {
    let mb: u64 = std::env::var("KOMANDO_THROUGHPUT_SFTP_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(512);
    let dir = std::env::temp_dir().join(format!("komando-throughput-sftp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let known_hosts = dir.join("known_hosts");

    // (label, one-way delay, bandwidth in bytes/s, file size): the slower links get about
    // four seconds' worth.
    let links: [(&str, Duration, Option<u64>, u64); 4] = [
        ("direct", Duration::ZERO, None, mb * 1_000_000),
        ("25 ms each way, 1 Gbit/s", Duration::from_millis(25), Some(125_000_000), 500_000_000),
        ("25 ms each way, 100 Mbit/s", Duration::from_millis(25), Some(12_500_000), 50_000_000),
        ("15 ms each way, 10 Mbit/s", Duration::from_millis(15), Some(1_250_000), 5_000_000),
    ];
    for (label, one_way, rate, size) in links {
        let (server_port, _server) = start_server_with_file(0, size, 4);
        let proxy = (one_way > Duration::ZERO || rate.is_some()).then(|| DelayProxy::start(server_port, one_way, rate));
        let port = proxy.as_ref().map_or(server_port, |p| p.port);

        let mut quiet = connect(&[port], "quiet", &known_hosts);
        quiet.wait_connected();
        let idle: Vec<Duration> = (0..20)
            .map(|_| {
                let latency = quiet.echo();
                std::thread::sleep(Duration::from_millis(10));
                latency
            })
            .collect();

        let answer = quiet.sink.open_sftp().expect("an SSH Session opens SFTP");
        let remote = Arc::new(futures::executor::block_on(answer).expect("a reply").expect("SFTP starts"));
        let local = dir.join(format!("downloads-{}", label.len()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let download = {
            let (remote, local, done) = (remote.clone(), local.clone(), done.clone());
            std::thread::spawn(move || {
                let start = Instant::now();
                let progress = komando::sftp::Progress::default();
                let path = futures::executor::block_on(komando::sftp::spawn(async move {
                    remote.download("/big.bin", &local, &progress).await
                }))
                .expect("the download task ran")
                .expect("the download succeeded");
                let elapsed = start.elapsed();
                done.store(true, std::sync::atomic::Ordering::Relaxed);
                (path, elapsed)
            })
        };

        let busy = type_until(&mut quiet, &done);
        let (path, elapsed) = download.join().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size, "the whole file arrived");
        let _ = std::fs::remove_dir_all(&local);

        // A folder of many small files, which download side by side.
        let start = Instant::now();
        let folder = futures::executor::block_on(komando::sftp::spawn({
            let (remote, local) = (remote.clone(), local.clone());
            async move { remote.download("/many", &local, &komando::sftp::Progress::default()).await }
        }))
        .expect("the download task ran")
        .expect("the folder downloaded");
        let folder_time = start.elapsed();
        let files: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().metadata().unwrap().len()).collect();
        assert_eq!(files.len(), MANY_FILES);
        assert!(files.iter().all(|&len| len == MANY_SIZE));
        let _ = std::fs::remove_dir_all(&local);

        // The same size the other way, from a local file.
        uploaded().lock().unwrap().clear();
        let source = dir.join("upload.bin");
        {
            use std::io::Write;
            let mut file = std::io::BufWriter::new(std::fs::File::create(&source).unwrap());
            let block: Vec<u8> = (0..1024 * 1024).map(|i| i as u8).collect();
            let mut left = size;
            while left > 0 {
                let n = left.min(block.len() as u64) as usize;
                file.write_all(&block[..n]).unwrap();
                left -= n as u64;
            }
        }
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let upload = {
            let (remote, source, done) = (remote.clone(), source.clone(), done.clone());
            std::thread::spawn(move || {
                let start = Instant::now();
                let progress = komando::sftp::Progress::default();
                futures::executor::block_on(komando::sftp::spawn(async move {
                    remote.upload(&source, "/up", "big.bin", false, &progress).await
                }))
                .expect("the upload task ran")
                .expect("the upload succeeded");
                let elapsed = start.elapsed();
                done.store(true, std::sync::atomic::Ordering::Relaxed);
                elapsed
            })
        };
        let busy_up = type_until(&mut quiet, &done);
        let up_elapsed = upload.join().unwrap();
        assert_eq!(uploaded().lock().unwrap().get("/up/big.bin"), Some(&size), "the whole file arrived");
        let _ = std::fs::remove_file(&source);

        // And a folder of small files.
        let folder = dir.join("many");
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..MANY_FILES {
            std::fs::write(folder.join(format!("file{i:03}.log")), vec![b'x'; MANY_SIZE as usize]).unwrap();
        }
        let start = Instant::now();
        futures::executor::block_on(komando::sftp::spawn({
            let (remote, folder) = (remote.clone(), folder.clone());
            async move { remote.upload(&folder, "/up", "many", false, &komando::sftp::Progress::default()).await }
        }))
        .expect("the upload task ran")
        .expect("the folder uploaded");
        let up_folder_time = start.elapsed();
        {
            let uploaded = uploaded().lock().unwrap();
            let files: Vec<_> = uploaded.iter().filter(|(path, _)| path.starts_with("/up/many/")).collect();
            assert_eq!(files.len(), MANY_FILES);
            assert!(files.iter().all(|(_, len)| **len == MANY_SIZE));
        }
        let _ = std::fs::remove_dir_all(&folder);

        eprintln!(
            "[{label}] download {:.0} MB in {:.2} s = {:.1} MB/s",
            size as f64 / 1e6,
            elapsed.as_secs_f64(),
            size as f64 / 1e6 / elapsed.as_secs_f64()
        );
        eprintln!(
            "[{label}] folder of {MANY_FILES} x {} KB in {:.2} s",
            MANY_SIZE / 1024,
            folder_time.as_secs_f64()
        );
        eprintln!("[{label}] typing, idle:               {}", percentiles(idle));
        if busy.is_empty() {
            eprintln!("[{label}] typing, while downloading: the download ended too soon to type");
        } else {
            eprintln!("[{label}] typing, while downloading: {}", percentiles(busy));
        }
        eprintln!(
            "[{label}] upload {:.0} MB in {:.2} s = {:.1} MB/s",
            size as f64 / 1e6,
            up_elapsed.as_secs_f64(),
            size as f64 / 1e6 / up_elapsed.as_secs_f64()
        );
        eprintln!(
            "[{label}] folder of {MANY_FILES} x {} KB uploaded in {:.2} s",
            MANY_SIZE / 1024,
            up_folder_time.as_secs_f64()
        );
        if busy_up.is_empty() {
            eprintln!("[{label}] typing, while uploading: the upload ended too soon to type");
        } else {
            eprintln!("[{label}] typing, while uploading:   {}", percentiles(busy_up));
        }
        quiet.sink.close();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// One stretch of the way between two machines: a one-way delay and a bandwidth cap in bytes
/// per second (see [`DelayProxy`]). `None` for two programs on this machine.
type Link = Option<(Duration, Option<u64>)>;

/// The link in front of a server at `port`: the port to connect to instead.
fn across(link: Link, port: u16, proxies: &mut Vec<DelayProxy>) -> u16 {
    match link {
        None => port,
        Some((one_way, rate)) => {
            let proxy = DelayProxy::start(port, one_way, rate);
            let port = proxy.port;
            proxies.push(proxy);
            port
        }
    }
}

/// `jumps` benchmark servers acting as Jump Hosts in front of one with the shell, each on its
/// own runtime, as separate machines would be.
struct Chain {
    /// The way to the shell, for [`bench_target`].
    ports: Vec<u16>,
    _servers: Vec<tokio::runtime::Runtime>,
    _proxies: Vec<DelayProxy>,
}

/// `first` is the link from Komando to the first server, `between` each link between two
/// servers. The shell's server prints `lines` lines and offers a file of `file_size` bytes.
fn chain(jumps: usize, lines: u64, file_size: u64, first: Link, between: Link) -> Chain {
    let (mut next, server) = start_server_with_file(lines, file_size, 4);
    let mut servers = vec![server];
    let mut proxies = Vec::new();
    let mut ports = Vec::new();
    for _ in 0..jumps {
        // The jump server in front of `next`, which it reaches across `between`.
        ports.push(across(between, next, &mut proxies));
        // A TCP connect takes a round trip across the link.
        let connect_delay = between.map_or(Duration::ZERO, |(one_way, _)| one_way * 2);
        let (port, server) = start_jump_server(connect_delay);
        servers.push(server);
        next = port;
    }
    ports.push(across(first, next, &mut proxies));
    ports.reverse();
    Chain { ports, _servers: servers, _proxies: proxies }
}

/// The two simulated links the Jump Host benchmarks use, 25 ms each way: 1 Gbit/s and 100 Mbit/s.
const GIGABIT: Link = Some((Duration::from_millis(25), Some(125_000_000)));
const FAST_ETHERNET: Link = Some((Duration::from_millis(25), Some(12_500_000)));

/// A temporary folder for a benchmark, and the known_hosts file in it.
fn bench_dir(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("komando-throughput-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let known_hosts = dir.join("known_hosts");
    (dir, known_hosts)
}

fn max_jumps() -> usize {
    std::env::var("KOMANDO_THROUGHPUT_JUMPS").ok().and_then(|v| v.parse().ok()).unwrap_or(2)
}

/// SSH output through one and two Jump Hosts, next to the same without one: each hop is a
/// further SSH connection inside the one before, with its own flow control and its own
/// decryption. The `throughput_through_jump_hosts_*` benchmarks share these notes:
///
/// All servers run on this machine, so they share its processors with Komando, unlike real
/// Jump Hosts. Each simulated link limits one connection: Sessions do not share bandwidth.
/// `KOMANDO_THROUGHPUT_JUMPS` sets the most Jump Hosts (default 2; 1 for typing and SFTP).
///
/// `KOMANDO_THROUGHPUT_LINES` sets the lines per run (default 1,000,000; a fifth of that over
/// 100 Mbit/s) and `KOMANDO_THROUGHPUT_RUNS` the runs (default 3).
#[test]
#[ignore]
fn throughput_through_jump_hosts_log_lines() {
    let lines: u64 = std::env::var("KOMANDO_THROUGHPUT_LINES").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000_000);
    let runs: usize = std::env::var("KOMANDO_THROUGHPUT_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let max_jumps = max_jumps();
    let (dir, known_hosts) = bench_dir("jumps");
    // (label, link to the first server, links between servers, share of `lines`, fewest jumps)
    let ways: [(&str, Link, Link, u64, usize); 4] = [
        ("this machine", None, None, 1, 0),
        ("25 ms, 1 Gbit/s to the first hop", GIGABIT, None, 1, 0),
        ("25 ms, 100 Mbit/s to the first hop", FAST_ETHERNET, None, 5, 0),
        ("25 ms, 1 Gbit/s on every hop", GIGABIT, GIGABIT, 1, 1),
    ];
    for (label, first, between, share, fewest) in ways {
        let lines = lines / share;
        for jumps in fewest..=max_jumps {
            let chain = chain(jumps, lines, 0, first, between);
            let mut results: Vec<Run> = (0..runs).map(|_| run_once(&chain.ports, lines, &known_hosts, false)).collect();
            results.sort_by_key(|run| run.elapsed);
            let secs: Vec<String> = results.iter().map(|run| format!("{:.3}", run.elapsed.as_secs_f64())).collect();
            let median = &results[results.len() / 2];
            eprintln!(
                "[{label}] {jumps} jumps: {lines} lines, median {:.3} s = {:.1} MB/s (runs {})",
                median.elapsed.as_secs_f64(),
                median.bytes as f64 / 1e6 / median.elapsed.as_secs_f64(),
                secs.join(", "),
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Typing in one Session while four others print 250,000 lines each, all through the same
/// Jump Host, next to the same without one; then how soon Ctrl+C stops a Session that prints.
/// See [`throughput_through_jump_hosts_log_lines`].
#[test]
#[ignore]
fn throughput_through_jump_hosts_typing() {
    let max_jumps = max_jumps();
    let (dir, known_hosts) = bench_dir("jumps-typing");
    for (label, first) in [("this machine", None), ("25 ms, 1 Gbit/s to the first hop", GIGABIT)] {
        for jumps in 0..=max_jumps.min(1) {
            let chain = chain(jumps, 250_000, 0, first, None);
            flood_and_type(&chain.ports, 4, 250_000, &known_hosts).print(&format!("[{label}] {jumps} jumps: "));
        }
    }
    // Ctrl+C in a Session that prints, where the window decides how much is still on its way.
    for (label, first, between) in [
        ("25 ms, 1 Gbit/s to the first hop", GIGABIT, None),
        ("25 ms, 100 Mbit/s to the first hop", FAST_ETHERNET, None),
        ("25 ms, 1 Gbit/s on every hop", GIGABIT, GIGABIT),
        ("25 ms, 100 Mbit/s on every hop", FAST_ETHERNET, FAST_ETHERNET),
    ] {
        for jumps in 0..=max_jumps {
            if jumps == 0 && between.is_some() {
                continue;
            }
            let chain = chain(jumps, 0, 0, first, between);
            let drain = interrupt(&chain.ports, &known_hosts);
            eprintln!("[{label}] {jumps} jumps: Ctrl+C while printing: output stopped after {:.0} ms", drain.as_secs_f64() * 1e3);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A large file downloading over SFTP on a Session's connection through a Jump Host, next to
/// the same without one, typing in that Session meanwhile. See
/// [`throughput_through_jump_hosts_log_lines`].
#[test]
#[ignore]
fn throughput_through_jump_hosts_sftp() {
    let max_jumps = max_jumps();
    let (dir, known_hosts) = bench_dir("jumps-sftp");
    for (label, first, size) in [
        ("25 ms, 1 Gbit/s to the first hop", GIGABIT, 500_000_000),
        ("25 ms, 100 Mbit/s to the first hop", FAST_ETHERNET, 50_000_000),
    ] {
        for jumps in 0..=max_jumps.min(1) {
            let chain = chain(jumps, 0, size, first, None);
            let mut quiet = connect(&chain.ports, "quiet", &known_hosts);
            quiet.wait_connected();
            let idle: Vec<Duration> = (0..20)
                .map(|_| {
                    let latency = quiet.echo();
                    std::thread::sleep(Duration::from_millis(10));
                    latency
                })
                .collect();
            let answer = quiet.sink.open_sftp().expect("an SSH Session opens SFTP");
            let remote = Arc::new(futures::executor::block_on(answer).expect("a reply").expect("SFTP starts"));
            let local = dir.join(format!("downloads-{jumps}-{size}"));
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let download = {
                let (remote, local, done) = (remote.clone(), local.clone(), done.clone());
                std::thread::spawn(move || {
                    let start = Instant::now();
                    let progress = komando::sftp::Progress::default();
                    let path = futures::executor::block_on(komando::sftp::spawn(async move {
                        remote.download("/big.bin", &local, &progress).await
                    }))
                    .expect("the download task ran")
                    .expect("the download succeeded");
                    let elapsed = start.elapsed();
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                    (path, elapsed)
                })
            };
            let busy = type_until(&mut quiet, &done);
            let (path, elapsed) = download.join().unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(), size, "the whole file arrived");
            let _ = std::fs::remove_dir_all(&local);
            eprintln!(
                "[{label}] {jumps} jumps: {:.0} MB in {:.2} s = {:.1} MB/s",
                size as f64 / 1e6,
                elapsed.as_secs_f64(),
                size as f64 / 1e6 / elapsed.as_secs_f64()
            );
            eprintln!("[{label}] {jumps} jumps: typing, idle:               {}", percentiles(idle));
            if !busy.is_empty() {
                eprintln!("[{label}] {jumps} jumps: typing, while downloading: {}", percentiles(busy));
            }
            quiet.sink.close();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// How long the operations that hold the terminal's lock take with a full Scrollback: while one
/// runs, output stops being parsed and the screen stops being drawn. Command Marks every
/// thousand lines, as if commands were typed between the logs.
#[test]
#[ignore]
fn throughput_lock_holders_with_full_scrollback() {
    fn time<R>(label: &str, f: impl FnOnce() -> R) -> R {
        let start = Instant::now();
        let result = f();
        eprintln!("  {label:<44} {:>9.2} ms", start.elapsed().as_secs_f64() * 1e3);
        result
    }
    for scrollback in [100_000usize, 500_000] {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let size = GridSize { cols: 177, rows: 42, cell_width: 9, cell_height: 17 };
        let term = new_term(size, scrollback, proxy.clone());
        let mut output = komando::session::ssh::Output::default();
        let mut marks = komando::marks::Marks::default();
        let mut data = Vec::new();
        for i in 0..scrollback as u64 + 1_000 {
            if i % 1_000 == 0 {
                output.feed(&term, &proxy, &data);
                data.clear();
                output.feed(&term, &proxy, b"[ops@web01 ~]$ tail -n 1000 app.log");
                marks.entered(&mut *term.lock());
                output.feed(&term, &proxy, b"\r\n");
                marks.output(&mut *term.lock());
            }
            log_line(i, &mut data);
        }
        output.feed(&term, &proxy, &data);
        marks.output(&mut *term.lock());
        eprintln!(
            "scrollback {scrollback}: {} rows, {} marks",
            term.lock().grid().history_size(),
            marks.list().len()
        );

        // Marks, once per frame while the command rail shows.
        time("marks: first look", || marks.rows(&*term.lock()).len());
        time("marks: nothing moved", || marks.rows(&*term.lock()).len());
        let mut line = Vec::new();
        log_line(0, &mut line);
        output.feed(&term, &proxy, &line);
        time("marks: after one more line", || marks.rows(&*term.lock()).len());
        let newest = *marks.rows(&*term.lock()).last().expect("marks");
        term.lock().grid_mut()[newest.1][Column(0)].set_hyperlink(None);
        time("marks: newest one gone (rescan)", || marks.rows(&*term.lock()).len());

        time("Copy output", || komando::session::scrollback_text(&*term.lock()).len());
        let raw = time("  of which the text", || {
            let term = term.lock();
            let grid = term.grid();
            let top = alacritty_terminal::index::Point::new(Line(-(grid.history_size() as i32)), Column(0));
            let bottom = alacritty_terminal::index::Point::new(Line(grid.screen_lines() as i32 - 1), grid.last_column());
            term.bounds_to_string(top, bottom)
        });
        time("  of which tidying it", || komando::session::tidy_export(&raw).len());

        let resize = |label: &str, cols: u16, rows: u16| {
            time(label, || {
                let mut term = term.lock();
                komando::session::resize(&mut *term, GridSize { cols, rows, ..size });
                komando::session::drop_blank_scrollback(&mut *term);
            })
        };
        resize("resize: one row less", 177, 41);
        resize("resize: one row more", 177, 42);
        resize("resize: one column narrower", 176, 42);
        resize("resize: one column wider", 177, 42);
        resize("resize: half as wide", 88, 42);
        resize("resize: back to full width", 177, 42);
        time("compact rows (in stretches, off the UI)", || komando::session::compact_rows(&term, 177));
        // Every row has to grow: wider than the rows have been.
        resize("resize: one column wider than ever", 178, 42);
        time("compact rows (in stretches, off the UI)", || komando::session::compact_rows(&term, 178));
    }
}

/// Sidebar collapse adds about 34 terminal columns: the resize on the UI thread, with a short
/// and a full Scrollback. No timing assertions: CPU speed and memory pressure vary between
/// development hosts.
#[test]
#[ignore]
fn throughput_sidebar_widen() {
    let size = GridSize { cols: 100, rows: 42, cell_width: 8, cell_height: 18 };
    for history in [1_000, 100_000] {
        let proxy = EventProxy::new(futures::channel::mpsc::unbounded().0);
        let term = new_term(size, history, proxy.clone());
        let mut data = Vec::new();
        for i in 0..history as u64 + 100 {
            log_line(i, &mut data);
        }
        komando::session::ssh::Output::default().feed(&term, &proxy, &data);
        let start = Instant::now();
        komando::session::resize(&mut *term.lock(), GridSize { cols: 134, ..size });
        let resized = start.elapsed();
        let start = Instant::now();
        komando::session::compact_rows(&term, 134);
        eprintln!(
            "sidebar width {history} rows: UI resize {:.2} ms, compaction (off the UI) {:.2} ms",
            resized.as_secs_f64() * 1e3,
            start.elapsed().as_secs_f64() * 1e3,
        );
    }
}

/// Resizes matching an SFTP divider dragged across a terminal with 56,000 log rows.
/// Measures synchronous reflow; the redraw cooldown and coalescing have separate unit tests.
#[test]
#[ignore]
fn throughput_sftp_divider_resize() {
    let size = GridSize { cols: 177, rows: 42, cell_width: 8, cell_height: 18 };
    let proxy = EventProxy::new(futures::channel::mpsc::unbounded().0);
    let term = new_term(size, 56_000, proxy.clone());
    let mut data = Vec::new();
    for i in 0..57_000 {
        log_line(i, &mut data);
    }
    komando::session::ssh::Output::default().feed(&term, &proxy, &data);
    for (label, widths) in [
        ("narrow blank margins", vec![176, 175, 174, 173, 172, 171, 170, 169]),
        ("narrow through text", vec![150, 130, 110, 90, 80, 70, 60]),
        ("widen again", vec![70, 80, 90, 110, 130, 150, 177]),
    ] {
        let mut timings = Vec::new();
        for cols in widths {
            let start = Instant::now();
            komando::session::resize(&mut *term.lock(), GridSize { cols, ..size });
            timings.push(start.elapsed());
        }
        timings.sort();
        let median = timings[timings.len() / 2];
        let max = *timings.last().unwrap();
        eprintln!("SFTP divider {label}: median {:.2} ms, max {:.2} ms", median.as_secs_f64() * 1e3, max.as_secs_f64() * 1e3);
    }
}

/// Counts live heap bytes while [`heap::counting`] is on, for the Scrollback memory benchmark.
/// Off, it costs one relaxed load per allocation, so the other benchmarks are unaffected.
mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    static ON: AtomicBool = AtomicBool::new(false);
    static LIVE: AtomicIsize = AtomicIsize::new(0);

    pub struct Counting;

    fn add(bytes: isize) {
        if ON.load(Ordering::Relaxed) {
            LIVE.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            add(layout.size() as isize);
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            add(layout.size() as isize);
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            add(-(layout.size() as isize));
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            add(new_size as isize - layout.size() as isize);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    /// Start (or stop) counting, from zero. Exact while nothing else allocates meanwhile.
    pub fn counting(on: bool) {
        LIVE.store(0, Ordering::Relaxed);
        ON.store(on, Ordering::Relaxed);
    }

    /// Heap bytes allocated and not freed since counting started.
    pub fn live() -> isize {
        LIVE.load(Ordering::Relaxed)
    }

    /// Memory the process has committed for itself: private bytes on Windows, the resident
    /// set elsewhere. Unlike [`live`], includes what the allocator keeps after a free.
    pub fn process() -> Option<u64> {
        #[cfg(windows)]
        {
            #[repr(C)]
            #[derive(Default)]
            struct Counters {
                cb: u32,
                page_faults: u32,
                peak_working_set: usize,
                working_set: usize,
                quota_peak_paged: usize,
                quota_paged: usize,
                quota_peak_non_paged: usize,
                quota_non_paged: usize,
                pagefile: usize,
                peak_pagefile: usize,
                private: usize,
            }
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetCurrentProcess() -> isize;
                fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
            }
            let mut counters = Counters { cb: size_of::<Counters>() as u32, ..Default::default() };
            let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
            (ok != 0).then_some(counters.private as u64)
        }
        #[cfg(not(windows))]
        {
            let status = std::fs::read_to_string("/proc/self/status").ok()?;
            let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
            Some(line[6..].trim().trim_end_matches("kB").trim().parse::<u64>().ok()? * 1024)
        }
    }
}

#[global_allocator]
static ALLOC: heap::Counting = heap::Counting;

/// Line `i` of a realistic mix: mostly log lines, with prompts, blank lines, short messages and
/// long lines (a JSON body, a stack frame with a long path) that wrap on a narrow terminal.
fn mixed_line(i: u64, out: &mut Vec<u8>) {
    use std::io::Write;
    let _ = match i % 16 {
        5 => write!(out, "\x1b[1;32mops@web01\x1b[0m:\x1b[1;34m~/app\x1b[0m$ tail -n 200 app.log\r\n"),
        6 | 13 => write!(out, "\r\n"),
        9 => write!(out, "ok\r\n"),
        11 => write!(
            out,
            "{{\"id\":{i},\"user\":\"user{}@example.com\",\"roles\":[\"reader\",\"writer\"],\"payload\":\"{}\",\"ts\":\"2026-11-13T10:00:00Z\"}}\r\n",
            i % 997,
            "x".repeat(120),
        ),
        15 => write!(
            out,
            "    at com.example.billing.invoices.InvoiceService.generateMonthlyInvoices(/srv/app/releases/2026-11-13/lib/billing/invoices/InvoiceService.java:{})\r\n",
            i % 4000,
        ),
        _ => {
            log_line(i, out);
            Ok(())
        }
    };
}

/// What a full Scrollback costs in memory, at the width of a large window and twice that, and
/// what a resize leaves behind before and after the rows are compacted. Also counts the cells
/// that hold anything, which is what a more compact row storage would need to keep.
///
/// Each case runs in a process of its own, so the process's memory isn't memory an earlier
/// case freed and the allocator kept. `KOMANDO_THROUGHPUT_MEMORY=500000x350` runs one case.
#[test]
#[ignore]
fn throughput_scrollback_memory() {
    if let Ok(case) = std::env::var("KOMANDO_THROUGHPUT_MEMORY") {
        let (scrollback, cols) = case.split_once('x').expect("lines x columns");
        memory_case(scrollback.parse().unwrap(), cols.parse().unwrap());
        return;
    }
    for case in ["100000x177", "100000x350", "500000x177", "500000x350"] {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["throughput_scrollback_memory", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
            .env("KOMANDO_THROUGHPUT_MEMORY", case)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
}

fn memory_case(scrollback: usize, cols: u16) {
    use alacritty_terminal::grid::Row;
    use alacritty_terminal::term::cell::{Cell, LineLength};
    let mib = |bytes: f64| bytes / (1024. * 1024.);
    let before = heap::process();
    let process = || before.zip(heap::process()).map_or("?".into(), |(a, b)| format!("{:.1} MiB", mib(b as f64 - a as f64)));
    // Windows' heap gives freed memory back to the system within about a second.
    let settled = || {
        std::thread::sleep(Duration::from_millis(1500));
        process()
    };
    let size = GridSize { cols, rows: 42, cell_width: 9, cell_height: 17 };
    heap::counting(true);
    let (tx, _rx) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    let term = new_term(size, scrollback, proxy.clone());
    let mut output = komando::session::ssh::Output::default();
    let mut data = Vec::new();
    let start = Instant::now();
    let mut lines = 0;
    while term.lock().grid().history_size() < scrollback {
        for _ in 0..2_000 {
            mixed_line(lines, &mut data);
            lines += 1;
        }
        output.feed(&term, &proxy, &data);
        proxy.clear_dirty();
        data.clear();
    }
    let fill = start.elapsed();
    let live = heap::live() as f64;
    let (rows, used) = {
        let term = term.lock();
        let grid = term.grid();
        let top = -(grid.history_size() as i32);
        let used: usize = (top..grid.screen_lines() as i32).map(|l| grid[Line(l)].line_length().0).sum();
        (grid.total_lines(), used)
    };
    let floor = rows * (cols as usize * size_of::<Cell>() + size_of::<Row<Cell>>());
    eprintln!(
        "scrollback {scrollback}, {cols} columns: {rows} rows from {lines} lines in {:.2} s (Cell {} bytes, Row {} bytes)",
        fill.as_secs_f64(),
        size_of::<Cell>(),
        size_of::<Row<Cell>>(),
    );
    eprintln!(
        "  full:  heap {:.1} MiB = {:.0} bytes/row (rows x columns x cell: {:.1} MiB), process {}",
        mib(live),
        live / rows as f64,
        mib(floor as f64),
        process(),
    );
    eprintln!(
        "  cells in use: {:.1}%, {:.0} per row; those alone as cells: {:.1} MiB",
        used as f64 * 100. / (rows * cols as usize) as f64,
        used as f64 / rows as f64,
        mib((used * size_of::<Cell>() + rows * size_of::<Row<Cell>>()) as f64),
    );

    // Trimmed, as the app does once output pauses.
    let start = Instant::now();
    komando::session::trim_scrollback(&term, &std::sync::atomic::AtomicBool::new(false));
    eprintln!(
        "  trimmed in {:.0} ms: heap {:.1} MiB = {:.0} bytes/row, process {}, settled {}",
        start.elapsed().as_secs_f64() * 1e3,
        mib(heap::live() as f64),
        heap::live() as f64 / rows as f64,
        process(),
        settled(),
    );

    // As long again: every row recycled, stored in full again as it is reused.
    let start = Instant::now();
    let mut more = 0;
    while more < scrollback {
        for _ in 0..2_000 {
            mixed_line(lines, &mut data);
            lines += 1;
            more += 1;
        }
        output.feed(&term, &proxy, &data);
        proxy.clear_dirty();
        data.clear();
    }
    eprintln!(
        "  all rows recycled in {:.2} s: heap {:.1} MiB, process {}",
        start.elapsed().as_secs_f64(),
        mib(heap::live() as f64),
        process(),
    );
    let start = Instant::now();
    komando::session::trim_scrollback(&term, &std::sync::atomic::AtomicBool::new(false));
    eprintln!(
        "    trimmed in {:.0} ms: heap {:.1} MiB, process {}, settled {}",
        start.elapsed().as_secs_f64() * 1e3,
        mib(heap::live() as f64),
        process(),
        settled(),
    );

    // One column wider than the rows have ever been, the way the app resizes; then the rows
    // are compacted, as the app does once the width has settled.
    let wider = GridSize { cols: cols + 1, ..size };
    let start = Instant::now();
    komando::session::resize(&mut *term.lock(), wider);
    let took = start.elapsed();
    eprintln!(
        "  one column wider: {:.1} ms, heap {:.1} MiB, process {}",
        took.as_secs_f64() * 1e3,
        mib(heap::live() as f64),
        process()
    );
    let start = Instant::now();
    komando::session::compact_rows(&term, wider.cols as usize);
    eprintln!(
        "    compacted in {:.0} ms: heap {:.1} MiB, process {}, settled {}",
        start.elapsed().as_secs_f64() * 1e3,
        mib(heap::live() as f64),
        process(),
        settled(),
    );

    // Half as wide, as when a split opens: the rows keep their allocations until compacted.
    let half = GridSize { cols: cols / 2, ..size };
    let start = Instant::now();
    komando::session::resize(&mut *term.lock(), half);
    eprintln!(
        "  half as wide: {:.1} ms, heap {:.1} MiB, process {}",
        start.elapsed().as_secs_f64() * 1e3,
        mib(heap::live() as f64),
        process()
    );
    let start = Instant::now();
    komando::session::compact_rows(&term, half.cols as usize);
    eprintln!(
        "    compacted in {:.0} ms: heap {:.1} MiB, process {}, settled {}",
        start.elapsed().as_secs_f64() * 1e3,
        mib(heap::live() as f64),
        process(),
        settled(),
    );
    drop((term, proxy, output));
    eprintln!("  closed: heap {:.1} MiB, process settled {}", mib(heap::live() as f64), settled());
    heap::counting(false);
}

/// The prompt the `flood` user's shell prints once Ctrl+C stopped it.
const FLOOD_PROMPT: &str = "flood-stopped$";

/// When the `flood` user's shell got Ctrl+C.
fn ctrl_c_arrived() -> &'static std::sync::Mutex<Option<Instant>> {
    static AT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    &AT
}

/// A shell that, once Enter is typed, prints colored logs like `yes` until Ctrl+C (byte 3)
/// arrives on the channel, then stops at once, the way a terminal driver drops its output queue
/// on an interrupt, and prints a prompt. Blocks of 32 KiB, the size of one SSH packet, so at
/// most one is under way when it stops.
fn flood(channel: Channel<Msg>) {
    *ctrl_c_arrived().lock().unwrap() = None;
    let (mut read, write) = channel.split();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let enter = Arc::new(tokio::sync::Notify::new());
    {
        let (stop, enter) = (stop.clone(), enter.clone());
        tokio::spawn(async move {
            while let Some(msg) = read.wait().await {
                let russh::ChannelMsg::Data { data } = msg else { continue };
                if data.contains(&b'\r') {
                    enter.notify_one();
                }
                if data.contains(&3) && !stop.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    *ctrl_c_arrived().lock().unwrap() = Some(Instant::now());
                }
            }
        });
    }
    tokio::spawn(async move {
        enter.notified().await;
        let mut block = Vec::with_capacity(40 * 1024);
        let mut i = 0u64;
        while !stop.load(std::sync::atomic::Ordering::SeqCst) {
            block.clear();
            while block.len() < 32 * 1024 - 200 {
                log_line(i, &mut block);
                i += 1;
            }
            if write.data(&block[..]).await.is_err() {
                return;
            }
        }
        let _ = write.data(format!("^C\r\n{FLOOD_PROMPT} ").as_bytes()).await;
        // An idle shell at its prompt until the Session closes.
        std::future::pending::<()>().await;
        drop(write);
    });
}

/// The index of the log line on screen row `line`, read back from its timestamp.
fn log_index_on(term: &alacritty_terminal::Term<EventProxy>, line: i32) -> Option<u64> {
    let grid = term.grid();
    let row = &grid[Line(line)];
    let text: String = (0..grid.columns().min(23)).map(|col| row[Column(col)].c).collect();
    let time = text.strip_prefix("2026-11-13 ")?;
    let (h, rest) = time.split_once(':')?;
    let (m, rest) = rest.split_once(':')?;
    let (s, ms) = rest.split_once('.')?;
    let ms = ms.get(..3)?;
    Some(h.parse::<u64>().ok()? * 3_600_000 + m.parse::<u64>().ok()? * 60_000 + s.parse::<u64>().ok()? * 1000 + ms.parse::<u64>().ok()?)
}

/// The bytes of log lines `from..to`.
fn log_bytes(from: u64, to: u64) -> u64 {
    let mut bytes = Vec::new();
    (from..to)
        .map(|i| {
            bytes.clear();
            log_line(i, &mut bytes);
            bytes.len() as u64
        })
        .sum()
}

/// The newest complete log line above the cursor.
fn last_log_index(term: &alacritty_terminal::Term<EventProxy>) -> Option<u64> {
    let cursor = term.grid().cursor.point.line.0;
    (1..6).find_map(|back| log_index_on(term, cursor - back))
}

struct CtrlC {
    /// From typing Ctrl+C until the prompt after it was on screen.
    to_prompt: Duration,
    /// From typing Ctrl+C until the server had it.
    to_server: Duration,
    /// Output parsed after Ctrl+C was typed, all of it printed before the server stopped.
    bytes_after: u64,
    /// Output parsed per second during the flood's last two seconds before Ctrl+C.
    rate: f64,
}

/// Type Enter to start a flood, let it run for three seconds, press Ctrl+C and wait for the
/// prompt, with a UI stand-in that draws once per frame.
fn ctrl_c_once(port: u16, known_hosts: &std::path::Path) -> CtrlC {
    let mut bench = connect(&[port], "flood", known_hosts);
    bench.wait_connected();
    // A moment at the prompt, then the command.
    std::thread::sleep(Duration::from_millis(300));
    bench.sink.write(b"\r".to_vec());
    let frame = Duration::from_micros(16_667);
    let start = Instant::now();
    let mut first: Option<(Instant, u64)> = None;
    let mut sent: Option<(Instant, u64)> = None;
    loop {
        match bench.next() {
            Some(SessionEvent::Wakeup) => {
                std::thread::sleep(frame);
                bench.proxy.clear_dirty();
                let term = bench.term.lock();
                let mut cells = 0usize;
                for indexed in term.renderable_content().display_iter {
                    cells += indexed.cell.c as usize & 1;
                }
                std::hint::black_box(cells);
                if let Some((at, index)) = sent {
                    let cursor = term.grid().cursor.point.line.0;
                    let row: String = (0..term.columns()).map(|col| term.grid()[Line(cursor)][Column(col)].c).collect();
                    if row.starts_with(FLOOD_PROMPT) {
                        let to_prompt = at.elapsed();
                        let last = last_log_index(&term).expect("log lines before the prompt");
                        drop(term);
                        bench.sink.close();
                        let arrived = ctrl_c_arrived().lock().unwrap().expect("the server got Ctrl+C");
                        let (first_at, first_index) = first.expect("output before Ctrl+C");
                        return CtrlC {
                            to_prompt,
                            to_server: arrived - at,
                            bytes_after: log_bytes(index + 1, last + 1),
                            rate: log_bytes(first_index + 1, index + 1) as f64 / (at - first_at).as_secs_f64(),
                        };
                    }
                } else if first.is_none() && start.elapsed() > Duration::from_secs(1) {
                    first = last_log_index(&term).map(|i| (Instant::now(), i));
                }
            }
            Some(SessionEvent::Status(Status::Disconnected(reason))) => panic!("{reason}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
        if sent.is_none() && start.elapsed() > Duration::from_secs(3) {
            let index = last_log_index(&bench.term.lock()).expect("flooding");
            let at = Instant::now();
            bench.sink.write(vec![3]);
            sent = Some((at, index));
        }
        assert!(start.elapsed() < Duration::from_secs(60), "the prompt never came");
    }
}

/// How long output keeps coming after Ctrl+C during a flood: everything the server sent before
/// it stopped still arrives and scrolls past. Directly and through simulated links, with the
/// shell's paced SSH window and, for comparison, with the fixed windows Komando used before:
/// 2 MiB with the operating system's receive buffer (up to 0.3.6), and 8 MiB with an 8 MiB
/// buffer (0.3.7). The links queue without limit, like a router with plenty of buffer: how much
/// queues is up to the window alone.
///
/// `KOMANDO_THROUGHPUT_RUNS` sets the runs per link and setting (default 3), and
/// `KOMANDO_THROUGHPUT_LINK` picks the links whose names contain it.
#[test]
#[ignore]
fn throughput_ctrl_c_during_a_flood() {
    let runs: usize = std::env::var("KOMANDO_THROUGHPUT_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let only = std::env::var("KOMANDO_THROUGHPUT_LINK").ok();
    let settings: [(&str, Option<(u32, bool)>); 3] = [
        ("paced", None),
        ("fixed 2 MiB", Some((2 * 1024 * 1024, false))),
        ("fixed 8 MiB", Some((8 * 1024 * 1024, true))),
    ];
    let dir = std::env::temp_dir().join(format!("komando-throughput-ctrlc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let known_hosts = dir.join("known_hosts");
    let links: [(&str, Duration, Option<u64>); 4] = [
        ("direct", Duration::ZERO, None),
        ("25 ms each way, 1 Gbit/s", Duration::from_millis(25), Some(125_000_000)),
        ("25 ms each way, 100 Mbit/s", Duration::from_millis(25), Some(12_500_000)),
        ("15 ms each way, 10 Mbit/s", Duration::from_millis(15), Some(1_250_000)),
    ];
    let (server_port, _server) = start_server(0, 4);
    for (label, one_way, rate) in links {
        if only.as_deref().is_some_and(|only| !label.contains(only)) {
            continue;
        }
        let proxy = (one_way > Duration::ZERO || rate.is_some()).then(|| DelayProxy::start(server_port, one_way, rate));
        let port = proxy.as_ref().map_or(server_port, |p| p.port);
        let mut results: Vec<Vec<CtrlC>> = settings.iter().map(|_| Vec::new()).collect();
        for _ in 0..runs {
            // Each setting in turn, so load from elsewhere on the machine hits them alike.
            for ((_, fixed), results) in settings.iter().zip(&mut results) {
                *komando::session::ssh::FIXED_WINDOW.lock().unwrap() = *fixed;
                results.push(ctrl_c_once(port, &known_hosts));
            }
        }
        *komando::session::ssh::FIXED_WINDOW.lock().unwrap() = None;
        for ((name, _), runs) in settings.iter().zip(results) {
            let stats = |key: fn(&CtrlC) -> f64| {
                let mut values: Vec<f64> = runs.iter().map(key).collect();
                values.sort_by(f64::total_cmp);
                (values[values.len() / 2], values[0], values[values.len() - 1])
            };
            let (prompt, prompt_lo, prompt_hi) = stats(|r| r.to_prompt.as_secs_f64() * 1e3);
            let (server, _, _) = stats(|r| r.to_server.as_secs_f64() * 1e3);
            let (bytes, bytes_lo, bytes_hi) = stats(|r| r.bytes_after as f64 / 1e6);
            let (rate, rate_lo, rate_hi) = stats(|r| r.rate / 1e6);
            eprintln!(
                "[{label}] [{name}] prompt {prompt:.0} ms after Ctrl+C ({prompt_lo:.0}-{prompt_hi:.0}), {bytes:.2} MB of output after it ({bytes_lo:.2}-{bytes_hi:.2}); Ctrl+C took {server:.0} ms to reach the server; flood {rate:.1} MB/s ({rate_lo:.1}-{rate_hi:.1})"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
