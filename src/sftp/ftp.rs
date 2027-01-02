//! FTP and FTPS (ADR 0023): a Files browser on an FTP server, with the operations it has on
//! SFTP and the same care (see the parent module). A download is written to a partial file
//! and renamed into place once complete; an upload goes to a partial file on the server,
//! renamed into place once complete; a replaced file is moved aside until its replacement is
//! in place.
//!
//! FTP runs one command at a time on a connection, and a transfer holds its connection until
//! it ends. So a few signed-in connections are kept: browsing takes one while transfers take
//! the others. Servers close connections left idle; they are opened again, with the same
//! sign-in, when next needed. A server that allows fewer connections gets fewer.
//!
//! Folders are listed with MLSD where the server offers it (RFC 3659), which says exactly what
//! each entry is and what the user may do with it, and with LIST otherwise, whose Unix or
//! Windows `dir` style lines are read as well as they can be.

mod download;
pub mod tls;

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures::{StreamExt as _, TryStreamExt as _};
use suppaftp::list::{ListParser, PosixPexQuery};
use suppaftp::tokio::AsyncRustlsConnector;
use suppaftp::types::FileType;
use suppaftp::{FtpError, FtpResult, Mode, Status};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use zeroize::Zeroizing;

use super::{
    Access, Allowed, DownloadMetadata, DownloadState, Entry, ErrorKind, Kind, Listing, OpError, Origin, Progress,
    Revision, S_IFDIR, S_IFLNK, S_IFREG, UploadClaim,
    all, copy_partial_path, create_download_dirs, create_download_file, depth, differs_in_case, file_name, finish_local, ignores_case, is_within, join, join_rel,
    local_file_name, map_download_names, only_name, parent, plan_local_checked, reserve_local, set_local_mode, transfer_buf_len, unread_error, walk_download_dirs,
};
use download::{read_data, receive};
pub use tls::Tls;

/// A control connection, plain or secured: the same type either way.
pub type Stream = suppaftp::tokio::AsyncRustlsFtpStream;
type DataStream = suppaftp::tokio::TransferStream<suppaftp::tokio::AsyncRustlsStream>;

/// The most connections kept to one server: one to browse with while transfers use the rest.
pub(super) const MAX_CONNECTIONS: usize = 4;
/// How long reaching the server may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the server may take to answer a command, including setup and completion of
/// a data connection.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// A connection idle for longer is checked (NOOP) before it is used again: servers close idle
/// connections after a while, many after a few minutes, some sooner.
const STALE_AFTER: Duration = Duration::from_secs(15);
const CHUNK: usize = 256 * 1024;

/// Where an FTP server is, and whether it is reached over TLS.
#[derive(Clone)]
pub struct Server {
    pub address: String,
    pub port: u16,
    /// Explicit FTPS (`AUTH TLS`); `None` for plain FTP.
    pub tls: Option<Tls>,
}

impl Server {
    /// "address:port", as trusted certificates are kept.
    pub fn at(&self) -> String {
        format!("{}:{}", self.address, self.port)
    }
}

/// Who signs in.
pub struct Login {
    pub user: String,
    pub password: Zeroizing<String>,
}

/// Why a connection couldn't be opened or signed in.
#[derive(Debug)]
pub enum Refusal {
    /// The server couldn't be reached, or stopped answering.
    Unreachable(String),
    /// The server turned away a control connection with FTP 421.
    Busy(String),
    /// Its certificate is neither vouched for by an authority nor the one trusted for it.
    Untrusted(tokio_rustls::rustls::pki_types::CertificateDer<'static>),
    /// It doesn't offer TLS: its answer to `AUTH TLS`.
    NoTls(String),
    /// The user name or password was refused: the server's words.
    SignIn(String),
    Other(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unreachable(why) | Refusal::Busy(why) | Refusal::Other(why) => f.write_str(why),
            Refusal::Untrusted(_) => f.write_str("The server's certificate isn't trusted."),
            Refusal::NoTls(said) => write!(f, "The server doesn't offer TLS ({said})."),
            Refusal::SignIn(said) => write!(f, "Sign-in refused: {said}"),
        }
    }
}

/// Open a connection to `server`, secured with TLS before anything else is sent when it has
/// TLS, not yet signed in. Data connections go to the address the control connection reached
/// (PASV's own address is often a private one behind NAT).
pub async fn connect(server: &Server) -> Result<Stream, Refusal> {
    let at = server.at();
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, crate::session::ssh::open_tcp(&server.address, server.port))
        .await
        .map_err(|_| Refusal::Unreachable(format!("{}{at}", crate::session::TIMED_OUT)))?
        .map_err(|err| Refusal::Unreachable(format!("Couldn't connect to {at}: {err}")))?;
    let ipv6 = tcp.peer_addr().is_ok_and(|addr| addr.ip().to_canonical().is_ipv6());
    let greeted = tokio::time::timeout(COMMAND_TIMEOUT, Stream::connect_with_stream(tcp))
        .await
        .map_err(|_| Refusal::Unreachable(format!("{at} accepted the connection but didn't answer as an FTP server.")))?;
    let stream = match greeted {
        Ok(stream) => stream,
        Err(FtpError::UnexpectedResponse(reply)) => {
            let why = format!("The server turned the connection away: {}", reply_text(&reply));
            return Err(if reply.status == Status::NotAvailable { Refusal::Busy(why) } else { Refusal::Other(why) });
        }
        Err(err) => return Err(Refusal::Unreachable(format!("Couldn't connect to {at}: {}", describe(&err)))),
    };
    let mut stream = match &server.tls {
        None => stream,
        Some(tls) => {
            let connector = AsyncRustlsConnector::from(tls.connector());
            let secured = tokio::time::timeout(COMMAND_TIMEOUT, stream.into_secure(connector, &server.address))
                .await
                .map_err(|_| Refusal::Unreachable("The server stopped answering while starting TLS.".into()))?;
            match secured {
                Ok(stream) => stream,
                Err(err) => {
                    if let Some(certificate) = tls.take_refused() {
                        return Err(Refusal::Untrusted(certificate));
                    }
                    return Err(match err {
                        FtpError::UnexpectedResponse(reply) => Refusal::NoTls(reply_text(&reply)),
                        FtpError::SecureError(why) if tls_transport_error(&why) => Refusal::Unreachable(format!("TLS failed: {why}")),
                        FtpError::SecureError(why) => Refusal::Other(format!("TLS failed: {why}")),
                        err => Refusal::Unreachable(format!("The connection dropped while starting TLS: {}", describe(&err))),
                    });
                }
            }
        }
    };
    stream.set_mode(if ipv6 { Mode::ExtendedPassive } else { Mode::Passive });
    stream.set_passive_nat_workaround(true);
    Ok(stream)
}

/// Sign in on a connection, and set it up for transfers: binary, and UTF-8 names when the
/// server needs that asked for.
pub async fn sign_in(stream: &mut Stream, login: &Login, features: &Features) -> Result<(), Refusal> {
    let signed_in = tokio::time::timeout(COMMAND_TIMEOUT, stream.login(login.user.as_str(), login.password.as_str()))
        .await
        .map_err(|_| Refusal::Unreachable("The server stopped answering while signing in.".into()))?;
    match signed_in {
        Ok(()) => {}
        Err(FtpError::UnexpectedResponse(reply)) if reply.status == Status::NotLoggedIn => return Err(Refusal::SignIn(reply_text(&reply))),
        Err(FtpError::UnexpectedResponse(reply)) if reply.status == Status::NotAvailable => return Err(Refusal::Busy(reply_text(&reply))),
        Err(FtpError::UnexpectedResponse(reply)) => return Err(Refusal::Other(format!("The server refused the sign-in: {}", reply_text(&reply)))),
        Err(err) => return Err(Refusal::Unreachable(format!("The connection dropped while signing in: {}", describe(&err)))),
    }
    // A file arrives as it is, never with its line endings changed.
    match timed(stream.transfer_type(FileType::Binary)).await {
        Ok(()) => {}
        Err(FtpError::UnexpectedResponse(reply)) => return Err(Refusal::Other(format!("The server refused binary transfers: {}", reply_text(&reply)))),
        Err(err) => return Err(Refusal::Unreachable(format!("The connection dropped while setting it up: {}", describe(&err)))),
    }
    if features.utf8 {
        // Refused is fine (names stay as they are); a reply that never came could still arrive
        // and be read as the next command's, so that connection isn't used.
        if let Err(err @ FtpError::ConnectionError(_)) = timed(stream.opts("UTF8", Some("ON"))).await {
            return Err(Refusal::Unreachable(format!("The connection dropped while setting it up: {}", describe(&err))));
        }
    }
    Ok(())
}

/// What a server says it can do (FEAT), as far as Komando uses it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features {
    /// MLSD and MLST: listings with exact facts.
    pub mlsd: bool,
    /// UTF8: names are sent as UTF-8 once asked (`OPTS UTF8 ON`).
    pub utf8: bool,
}

impl Features {
    /// Ask the server. One that doesn't know FEAT can do none of it. `Err` when no answer
    /// came: one could still arrive and be read as the next command's, so `stream` mustn't be
    /// used again.
    pub async fn ask(stream: &mut Stream) -> Result<Self, FtpError> {
        let features = match timed(stream.feat()).await {
            Ok(features) => features,
            Err(err @ FtpError::ConnectionError(_)) => return Err(err),
            Err(_) => return Ok(Self::default()),
        };
        let has = |name: &str| features.keys().any(|key| key.trim().eq_ignore_ascii_case(name));
        Ok(Self { mlsd: has("MLST"), utf8: has("UTF8") })
    }
}

// ---- the connections ------------------------------------------------------------------

/// Whether `LIST -a` works on the server: not asked yet, yes, no.
const DASH_A_UNKNOWN: u8 = 0;
const DASH_A_YES: u8 = 1;
const DASH_A_NO: u8 = 2;

/// A signed-in FTP server: its connections, opened as needed, up to [`MAX_CONNECTIONS`].
pub struct Ftp {
    server: Server,
    login: Login,
    features: Features,
    /// The folder the server signs in to.
    pub home: String,
    idle: Mutex<Vec<Idle>>,
    /// Connections that may be open at once; fewer once the server refuses one more.
    permits: tokio::sync::Semaphore,
    /// Connections open now, idle or in use.
    open: AtomicUsize,
    /// See [`DASH_A_UNKNOWN`].
    dash_a: AtomicU8,
    /// Downloads on this IPv4 server needed PASV instead of EPSV.
    pasv_downloads: AtomicBool,
    /// Remote paths an upload is writing to right now.
    uploading: Mutex<HashSet<String>>,
}

struct Idle {
    stream: Stream,
    since: Instant,
}

/// A connection in use. Back among the idle ones when dropped, unless the last command on it
/// failed in a way that leaves it unusable (or was cut short).
struct Conn<'a> {
    ftp: &'a Ftp,
    stream: Option<Stream>,
    keep: bool,
    _permit: tokio::sync::SemaphorePermit<'a>,
}

impl std::ops::Deref for Conn<'_> {
    type Target = Stream;

    fn deref(&self) -> &Stream {
        self.stream.as_ref().expect("held until dropped")
    }
}

impl std::ops::DerefMut for Conn<'_> {
    fn deref_mut(&mut self) -> &mut Stream {
        // Cut short, a command leaves its reply unread, and the next one would take it for its own:
        // not reused until `settle` has seen how this one went.
        self.keep = false;
        self.stream.as_mut().expect("held until dropped")
    }
}

impl Drop for Conn<'_> {
    fn drop(&mut self) {
        let Some(stream) = self.stream.take() else { return };
        if self.keep {
            self.ftp.idle.lock().unwrap_or_else(|e| e.into_inner()).push(Idle { stream, since: Instant::now() });
        } else {
            self.ftp.open.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Conn<'_> {
    /// The result of a command on this connection. A connection whose command was refused is
    /// fine to use again; one that dropped, timed out or got an answer it couldn't read isn't.
    fn settle<T>(&mut self, result: FtpResult<T>) -> FtpResult<T> {
        self.keep = match &result {
            Ok(_) => true,
            Err(FtpError::UnexpectedResponse(reply)) => !matches!(
                reply.status,
                Status::NotAvailable | Status::CannotOpenDataConnection | Status::TransferAborted
            ),
            Err(_) => false,
        };
        result
    }

    fn settle_download<T>(&mut self, result: FtpResult<T>, remote: &str) -> Result<T, OpError> {
        let input = self.settle(result).map_err(|err| ftp_error(err).at(remote))?;
        // A canceled data stream may leave a final reply unread on the control connection.
        // Only a completed transfer puts it back into the pool.
        self.keep = false;
        Ok(input)
    }
}

/// Wait for `future` for up to [`COMMAND_TIMEOUT`].
async fn timed<T>(future: impl Future<Output = FtpResult<T>>) -> FtpResult<T> {
    tokio::time::timeout(COMMAND_TIMEOUT, future)
        .await
        .unwrap_or_else(|_| Err(FtpError::ConnectionError(std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"))))
}

/// The most of one folder's listing that is read. A folder this large is of no use in a list,
/// and a server that never stops sending must not fill the memory.
const LISTING_LINES: usize = 1_000_000;
const LISTING_BYTES: u64 = 256 * 1024 * 1024;

/// How long a whole listing may take, however slowly it arrives.
const LISTING_TIMEOUT: Duration = Duration::from_secs(600);

/// The lines a listing `command` sends for the current folder. A large folder on a slow link takes
/// longer than [`COMMAND_TIMEOUT`], which is for each line and answer here, not for all of them.
async fn listed(stream: &mut Stream, command: &str) -> FtpResult<Vec<String>> {
    let (_, data) = timed(stream.custom_data_command(command, &[Status::AboutToSend, Status::AlreadyOpen])).await?;
    let mut data = tokio::io::BufReader::new(data);
    let lines = tokio::time::timeout(LISTING_TIMEOUT, read_listing(&mut data, LISTING_LINES, LISTING_BYTES))
        .await
        .unwrap_or_else(|_| Err(FtpError::ConnectionError(std::io::ErrorKind::TimedOut.into())))?;
    timed(data.into_inner().finish()).await?;
    Ok(lines)
}

/// The lines of `data`, without empty ones. More than `max_lines` or `max_bytes` is an error, and so
/// is one that takes longer than [`COMMAND_TIMEOUT`] to come.
async fn read_listing(data: impl tokio::io::AsyncBufRead + Unpin, max_lines: usize, max_bytes: u64) -> FtpResult<Vec<String>> {
    use tokio::io::AsyncBufReadExt as _;
    let too_large = || FtpError::ConnectionError(std::io::ErrorKind::FileTooLarge.into());
    let mut data = data.take(max_bytes + 1);
    let (mut lines, mut line) = (Vec::new(), Vec::new());
    while timed(async { data.read_until(b'\n', &mut line).await.map_err(FtpError::ConnectionError) }).await? > 0 {
        if data.limit() == 0 || lines.len() == max_lines {
            return Err(too_large());
        }
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if !text.is_empty() {
            lines.push(String::from_utf8_lossy(text).into_owned());
        }
        line.clear();
    }
    Ok(lines)
}

/// What a listing entry is before links are looked into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Dir,
    File,
    /// A symlink: what it points to is found out with CWD.
    Link,
    Other,
}

/// An entry as listed, before it becomes an [`Entry`].
#[derive(Clone, Debug, PartialEq)]
struct Raw {
    name: String,
    seen: Seen,
    size: Option<u64>,
    mtime: Option<u32>,
    /// Exact time from MLST, as opposed to a display time inferred from LIST.
    modified: Option<chrono::NaiveDateTime>,
    /// Permission bits, without the type.
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
    access: Access,
}

/// The path in PWD's answer, where a quote in it is doubled (RFC 959, appendix II).
fn unquoted(path: String) -> String {
    if path.contains("\"\"") { path.replace("\"\"", "\"") } else { path }
}

/// Takes a connection off `Ftp::open` when dropped, unless forgotten.
struct Uncount<'a>(&'a AtomicUsize);

impl Drop for Uncount<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Ftp {
    /// The server signed in to on `stream`, which becomes its first connection.
    pub async fn new(server: Server, login: Login, features: Features, mut stream: Stream) -> Self {
        let pwd = timed(stream.pwd()).await;
        // No answer: one could still arrive and be read as the next command's, so the pool
        // opens a fresh connection instead.
        let usable = !matches!(pwd, Err(FtpError::ConnectionError(_)));
        let home = pwd.ok().filter(|home| home.starts_with('/')).map_or_else(|| "/".into(), unquoted);
        let idle: Vec<Idle> = usable.then(|| Idle { stream, since: Instant::now() }).into_iter().collect();
        Self {
            server,
            login,
            features,
            home,
            open: AtomicUsize::new(idle.len()),
            idle: Mutex::new(idle),
            permits: tokio::sync::Semaphore::new(MAX_CONNECTIONS),
            dash_a: AtomicU8::new(DASH_A_UNKNOWN),
            pasv_downloads: AtomicBool::new(false),
            uploading: Mutex::default(),
        }
    }

    /// Where it signed in: "user@address:port".
    pub fn endpoint(&self) -> super::Endpoint {
        let at = format!("{}@{}", self.login.user, self.server.at());
        super::Endpoint { route: format!("{at}{}", if self.server.tls.is_some() { " (FTPS)" } else { " (FTP)" }), at }
    }

    /// Drop extra idle control connections when the browser is hidden, keeping at most one
    /// warm connection so returning is instant while freeing extra TLS and socket buffers.
    pub fn trim_idle(&self) -> bool {
        let extras = {
            let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
            if idle.len() <= 1 {
                return false;
            }
            let keep = idle.pop();
            let extras = std::mem::take(&mut *idle);
            if let Some(conn) = keep {
                idle.push(conn);
            }
            extras
        };
        let dropped = extras.len();
        drop(extras);
        self.open.fetch_sub(dropped, Ordering::Relaxed);
        true
    }

    /// A connection: an idle one that still answers, or a new one.
    async fn conn(&self) -> Result<Conn<'_>, OpError> {
        loop {
            let permit = self.permits.acquire().await.map_err(|_| OpError::connection())?;
            loop {
                let idle = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
                let Some(Idle { mut stream, since }) = idle else { break };
                // Uncounted if it goes: the server closed it, or the probe was canceled and
                // dropped it.
                let counted = Uncount(&self.open);
                if since.elapsed() < STALE_AFTER || timed(stream.noop()).await.is_ok() {
                    std::mem::forget(counted);
                    return Ok(Conn { ftp: self, stream: Some(stream), keep: false, _permit: permit });
                }
                drop(counted);
            }
            match self.open_conn().await {
                Ok(stream) => {
                    self.open.fetch_add(1, Ordering::Relaxed);
                    return Ok(Conn { ftp: self, stream: Some(stream), keep: false, _permit: permit });
                }
                // The server allows fewer connections than Komando would open: one fewer from
                // now on, and this waits for one of those in use.
                Err(Refusal::Busy(_)) if self.open.load(Ordering::Relaxed) > 0 => {
                    log::info!("{}: using one fewer FTP connection", self.server.at());
                    permit.forget();
                }
                Err(err) => return Err(refusal_error(err)),
            }
        }
    }

    async fn open_conn(&self) -> Result<Stream, Refusal> {
        let mut stream = connect(&self.server).await?;
        sign_in(&mut stream, &self.login, &self.features).await?;
        Ok(stream)
    }

    // ---- looking ----------------------------------------------------------------------

    pub async fn exists(&self, path: &str) -> Result<bool, OpError> {
        let mut c = self.conn().await?;
        Ok(self.stat_on(&mut c, path).await?.is_some())
    }

    /// What is at `path`, if anything: its kind (following a link), size and mode.
    async fn stat_on(&self, c: &mut Conn<'_>, path: &str) -> Result<Option<Raw>, OpError> {
        if self.features.mlsd {
            let result = timed(c.mlst(Some(path))).await;
            return match c.settle(result) {
                Ok(line) => match parse_mlsx(&line) {
                    Some(mut raw) if raw.seen == Seen::Link => {
                        raw.seen = self.follow_on(c, path).await?;
                        Ok(Some(raw))
                    }
                    Some(raw) => Ok(Some(raw)),
                    None => Ok(Some(Raw::unknown(file_name(path), Seen::File))),
                },
                Err(FtpError::UnexpectedResponse(reply)) if is_missing(&reply) => Ok(None),
                Err(err) => Err(ftp_error(err).at(path)),
            };
        }
        // Without MLST: a folder if CWD goes in, else whatever its folder's listing says.
        let result = timed(c.cwd(path)).await;
        match c.settle(result) {
            Ok(()) => return Ok(Some(Raw::unknown(file_name(path), Seen::Dir))),
            Err(err) if !c.keep => return Err(ftp_error(err).at(path)),
            Err(_) => {}
        }
        let Some(dir) = parent(path) else { return Ok(Some(Raw::unknown("/", Seen::Dir))) };
        let name = file_name(path);
        let listed = match self.list_on(c, &dir).await {
            Ok((_, entries, _)) => entries,
            Err(err) if err.kind == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let Some(mut raw) = listed.into_iter().find(|raw| raw.name == name) else {
            // Some servers leave files out of their listings (hidden ones, say), and a line can be in
            // a style that isn't known. Taken for free, the name would be written over.
            let size = timed(c.size(path)).await;
            let size = revision_fact(c, size, path)?;
            return Ok(size.map(|size| Raw { size: Some(size as u64), ..Raw::unknown(name, Seen::File) }));
        };
        if raw.seen == Seen::Link {
            raw.seen = self.follow_on(c, path).await?;
        }
        Ok(Some(raw))
    }

    /// What the link at `path` points to: a folder if CWD goes in, else taken for a file.
    async fn follow_on(&self, c: &mut Conn<'_>, path: &str) -> Result<Seen, OpError> {
        let result = timed(c.cwd(path)).await;
        match c.settle(result) {
            Ok(()) => Ok(Seen::Dir),
            Err(FtpError::UnexpectedResponse(_)) => Ok(Seen::File),
            Err(err) => Err(ftp_error(err)),
        }
    }

    /// The folder at `path` (its full path as the server names it), its entries without `.`
    /// and `..`, and what the user may do in it.
    async fn list_on(&self, c: &mut Conn<'_>, path: &str) -> Result<(String, Vec<Raw>, Access), OpError> {
        let result = timed(c.cwd(path)).await;
        c.settle(result).map_err(|err| ftp_error(err).at(path))?;
        let result = timed(c.pwd()).await;
        let dir = match c.settle(result) {
            Ok(dir) if dir.starts_with('/') => unquoted(dir),
            Ok(_) | Err(FtpError::UnexpectedResponse(_)) => path.to_string(),
            Err(err) => return Err(ftp_error(err).at(path)),
        };
        let (entries, access) = self.list_current_on(c, &dir).await?;
        Ok((dir, entries, access))
    }

    async fn list_current_on(&self, c: &mut Conn<'_>, dir: &str) -> Result<(Vec<Raw>, Access), OpError> {
        if self.features.mlsd {
            let result = listed(c, "MLSD").await;
            let lines = c.settle(result).map_err(|err| ftp_error(err).at(dir))?;
            let mut access = Access::UNKNOWN;
            let mut entries = Vec::with_capacity(lines.len());
            for line in &lines {
                if let Some(facts) = mlsx_facts(line) {
                    match facts.kind {
                        Some(MlsxKind::Cdir) => access = facts.access(true),
                        Some(MlsxKind::Pdir) => {}
                        _ => entries.extend(facts.raw().filter(|raw| crate::sftp::one_name(&raw.name))),
                    }
                }
            }
            return Ok((entries, access));
        }
        let lines = self.list_lines(c, dir).await?;
        Ok((lines.iter().filter_map(|line| parse_list_line(line)).collect(), Access::UNKNOWN))
    }

    /// LIST of the current folder, `LIST -a` where the server takes it: many Unix servers
    /// leave hidden files out of a plain LIST.
    async fn list_lines(&self, c: &mut Conn<'_>, dir: &str) -> Result<Vec<String>, OpError> {
        if self.dash_a.load(Ordering::Relaxed) != DASH_A_NO {
            let result = listed(c, "LIST -a").await;
            match c.settle(result) {
                // A server that took "-a" for a name may list nothing: not trusted until it
                // has listed something.
                Ok(lines) if lines.iter().any(|line| parse_list_line(line).is_some()) => {
                    self.dash_a.store(DASH_A_YES, Ordering::Relaxed);
                    return Ok(lines);
                }
                Ok(_) => {}
                Err(FtpError::UnexpectedResponse(_)) if self.dash_a.load(Ordering::Relaxed) == DASH_A_UNKNOWN => {
                    self.dash_a.store(DASH_A_NO, Ordering::Relaxed);
                }
                Err(err) => return Err(ftp_error(err).at(dir)),
            }
        }
        let result = listed(c, "LIST").await;
        c.settle(result).map_err(|err| ftp_error(err).at(dir))
    }

    /// A folder's entries with links as links. Many servers' MLSD describes a link by what it
    /// points at (a link to a folder as a folder); their LIST shows it as a link.
    async fn list_unfollowed_on(&self, c: &mut Conn<'_>, path: &str) -> Result<Vec<Raw>, OpError> {
        let (dir, mut raws, _) = self.list_on(c, path).await?;
        if self.features.mlsd {
            // `list_on` left the connection in the folder.
            let confirmed_dirs = mark_links(&mut raws, &self.list_lines(c, &dir).await?);
            for raw in &mut raws {
                // MLSD reports symlinks to folders as `type=dir`. Without positive evidence from
                // LIST that this entry is a real directory (e.g. LIST omitted a hidden entry),
                // never descend into it during recursive deletion.
                if raw.seen == Seen::Dir && !confirmed_dirs.contains(&raw.name) {
                    raw.seen = Seen::Other;
                }
            }
        }
        Ok(raws)
    }

    /// List a folder. Symlinks are looked into to show what they point at.
    pub async fn list(&self, path: &str) -> Result<Listing, OpError> {
        let mut c = self.conn().await?;
        let (dir, raws, access) = self.list_on(&mut c, path).await?;
        let mut entries = Vec::with_capacity(raws.len());
        for mut raw in raws {
            let link = raw.seen == Seen::Link;
            if link {
                raw.seen = self.follow_on(&mut c, &join(&dir, &raw.name)).await?;
            }
            entries.push(raw.entry(&dir, link));
        }
        Ok(Listing { path: dir, entries, access })
    }

    // ---- changing -----------------------------------------------------------------------

    pub async fn mkdir(&self, path: &str) -> Result<(), OpError> {
        let mut c = self.conn().await?;
        if self.stat_on(&mut c, path).await?.is_some() {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{}\" already exists", file_name(path))));
        }
        let result = timed(c.mkdir(path)).await;
        c.settle(result).map_err(|err| ftp_error(err).at(path))
    }

    /// Rename or move. Fails rather than replace an existing file.
    pub async fn rename(&self, from: &str, to: &str) -> Result<(), OpError> {
        if from == to {
            return Ok(());
        }
        let mut c = self.conn().await?;
        if self.stat_on(&mut c, to).await?.is_some() {
            // On a server that ignores case, it may be `from` itself.
            let own = match differs_in_case(from, to) {
                Some(dir) => only_name(from, to, self.list_on(&mut c, &dir).await?.1.iter().map(|raw| raw.name.as_str())),
                None => false,
            };
            if !own {
                return Err(OpError::new(ErrorKind::Exists, format!("\"{}\" already exists in {}", file_name(to), parent(to).unwrap_or_default())));
            }
        }
        Self::rename_on(&mut c, from, to).await
    }

    async fn rename_on(c: &mut Conn<'_>, from: &str, to: &str) -> Result<(), OpError> {
        let result = timed(c.rename(from, to)).await;
        c.settle(result).map_err(|err| ftp_error(err).at(from))
    }

    /// Delete a file, or a folder with everything in it. Symlinks are removed, never followed.
    pub async fn remove(&self, path: &str) -> Result<(), OpError> {
        let mut c = self.conn().await?;
        // A file, or a link to anything: DELE takes it.
        let result = timed(c.rm(path)).await;
        let refused = match c.settle(result) {
            Ok(()) => return Ok(()),
            Err(FtpError::UnexpectedResponse(reply)) => reply,
            Err(err) => return Err(ftp_error(err).at(path)),
        };
        // Only a folder itself is emptied, never one a link points at: DELE refused for a link
        // (its folder isn't writable) mustn't delete what the link leads to instead.
        let is_dir = match parent(path) {
            None => true,
            Some(dir) => {
                let name = file_name(path);
                self.list_unfollowed_on(&mut c, &dir).await?.iter().any(|raw| raw.name == name && raw.seen == Seen::Dir)
            }
        };
        if !is_dir {
            return Err(reply_error(&refused).at(path));
        }
        // Every file costs a round trip: they share the connection pool, as downloads do, which
        // this connection goes back to first.
        drop(c);
        // A level of folders at a time: list them, delete their files as they are found. Then
        // the folders themselves, deepest level first.
        let mut levels = vec![vec![path.to_string()]];
        let mut plan = crate::sftp::PlanSize::default();
        loop {
            let level = levels.last().expect("starts with one");
            let below: Vec<Vec<String>> = futures::stream::iter(level.clone())
                .map(|dir| async move {
                    let mut c = self.conn().await?;
                    let raws = self.list_unfollowed_on(&mut c, &dir).await?;
                    drop(c);
                    let (folders, files): (Vec<Raw>, Vec<Raw>) = raws.into_iter().partition(|raw| raw.seen == Seen::Dir);
                    let at_once = deletes_at_once(files.len());
                    let jobs = files.into_iter().map(|raw| {
                        let file = join(&dir, &raw.name);
                        async move {
                            let mut c = self.conn().await?;
                            let result = timed(c.rm(file.as_str())).await;
                            c.settle(result).map_err(|err| ftp_error(err).at(&file))
                        }
                    });
                    all(jobs, at_once).await?;
                    Ok::<_, OpError>(folders.into_iter().map(|raw| join(&dir, &raw.name)).collect())
                })
                .buffer_unordered(MAX_CONNECTIONS)
                .try_collect()
                .await?;
            let below: Vec<String> = below.into_iter().flatten().collect();
            plan.add(below.iter().map(String::as_str))?;
            if below.is_empty() {
                break;
            }
            levels.push(below);
        }
        for level in levels.into_iter().rev() {
            let at_once = deletes_at_once(level.len());
            let jobs = level.into_iter().map(|dir| async move {
                let mut c = self.conn().await?;
                let result = timed(c.rmdir(dir.as_str())).await;
                c.settle(result).map_err(|err| ftp_error(err).at(&dir))
            });
            all(jobs, at_once).await?;
        }
        Ok(())
    }

    /// Move `from` to `to`, replacing what is at `to`, which is moved aside until the new one
    /// is in its place (see `Sftp::rename_replacing`).
    pub async fn rename_replacing(&self, from: &str, to: &str) -> Result<(), OpError> {
        if from == to {
            return Ok(());
        }
        if is_within(from, to) {
            return Err(OpError::new(ErrorKind::Other, format!("\"{}\" is inside the \"{}\" it would replace.", file_name(from), file_name(to))));
        }
        if !self.exists(to).await? {
            return self.rename(from, to).await;
        }
        self.replace_existing(to, async {
            let mut c = self.conn().await?;
            Self::rename_on(&mut c, from, to).await
        })
        .await
    }

    /// Put something in the place of `to`, which exists, with `put_in`; the old one goes back
    /// if that fails.
    async fn replace_existing(&self, to: &str, put_in: impl Future<Output = Result<(), OpError>>) -> Result<(), OpError> {
        let aside = copy_partial_path(to, &crate::model::new_id());
        let moved = {
            let mut c = self.conn().await?;
            Self::rename_on(&mut c, to, &aside).await
        };
        if let Err(err) = moved {
            // Only the answer may have been lost: then it is there, under a name no one looks for.
            if err.kind == ErrorKind::Connection
                && let Ok(mut c) = self.conn().await
                && Self::rename_on(&mut c, &aside, to).await.is_ok()
            {
                log::info!("put {to} back from {aside}");
            }
            return Err(err.at(to));
        }
        if let Err(mut err) = put_in.await {
            let restored = match self.conn().await {
                Ok(mut c) => Self::rename_on(&mut c, &aside, to).await,
                Err(err) => Err(err),
            };
            if let Err(restore) = restored {
                log::warn!("putting the replaced {to} back from {aside}: {restore}");
                err.message = format!("{}. The original \"{}\" couldn't be put back and is kept as {aside}", err.message, file_name(to));
            }
            return Err(err);
        }
        if let Err(err) = self.remove(&aside).await {
            log::warn!("removing the replaced {aside}: {err}");
        }
        Ok(())
    }

    /// Copy a file or folder on the server. FTP can't copy on the server, so it comes down to
    /// this computer and goes back up, as an upload does (partial first, renamed into place).
    pub async fn copy(&self, from: &str, to: &str, replace: bool) -> Result<(), OpError> {
        if is_within(to, from) {
            return Err(OpError::new(ErrorKind::Other, format!("\"{}\" can't be copied into itself.", file_name(from))));
        }
        let exists = self.exists(to).await?;
        if exists && !replace {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{}\" already exists in {}", file_name(to), parent(to).unwrap_or_default())));
        }
        if exists && is_within(from, to) {
            return Err(OpError::new(ErrorKind::Other, format!("\"{}\" is inside the \"{}\" it would replace.", file_name(from), file_name(to))));
        }
        let staging = std::env::temp_dir().join(format!("komando-ftp-copy-{}", crate::model::new_id()));
        // Only this user may read what passes through: the temp folder is shared on Linux.
        crate::model::create_private_dir(&staging).map_err(|err| OpError::new(ErrorKind::Other, format!("{err:#}")))?;
        let guard = super::TempDirGuard::new(staging);
        let progress = Progress::default();
        let result = async {
            let (local, origin) = self.download_staged(from, guard.path(), &progress).await?;
            let dir = parent(to).unwrap_or_else(|| "/".into());
            self.upload_from(&local, &dir, file_name(to), replace, &progress, Some(&origin)).await.map(drop)
        }
        .await;
        drop(guard);
        result
    }

    // ---- downloads ----------------------------------------------------------------------

    /// Download a file or folder into `local_dir` (see `Sftp::download`).
    pub async fn download(&self, remote_path: &str, local_dir: &Path, progress: &Progress) -> Result<PathBuf, OpError> {
        let mut state = DownloadState::default();
        progress.start_at(0);
        let result = self.download_attempt(remote_path, local_dir, progress, &mut state).await;
        state.after(&result, progress).await;
        result
    }

    /// Download what goes on to a server from here, and what of it can't be kept here.
    pub(super) async fn download_staged(&self, remote_path: &str, staging: &Path, progress: &Progress) -> Result<(PathBuf, Origin), OpError> {
        let mut state = DownloadState::staged();
        progress.start_at(0);
        let result = self.download_attempt(remote_path, staging, progress, &mut state).await;
        state.after(&result, progress).await;
        result.map(|local| (local, state.origin.take().unwrap_or_default()))
    }

    pub(super) async fn download_attempt(
        &self, remote_path: &str, local_dir: &Path, progress: &Progress, state: &mut DownloadState,
    ) -> Result<PathBuf, OpError> {
        // A pooled connection may have been left in any directory by its last operation.
        let absolute = (!remote_path.starts_with('/')).then(|| join(&self.home, remote_path));
        let remote_path = absolute.as_deref().unwrap_or(remote_path);
        let mut c = self.conn().await?;
        let raw = self.stat_on(&mut c, remote_path).await?.ok_or_else(|| OpError::not_found().at(remote_path))?;
        match raw.seen {
            Seen::Dir => {
                drop(c);
                state.discard().await;
                let name = local_file_name(file_name(remote_path));
                return self.download_dir(remote_path, local_dir, &name, progress, state.origin.as_mut()).await;
            }
            Seen::Other => {
                return Err(OpError::new(ErrorKind::Unsupported, format!("\"{}\" is not a regular file, so it can't be downloaded.", file_name(remote_path))));
            }
            Seen::File | Seen::Link => {}
        }
        let info = DownloadMetadata { size: raw.size, mode: raw.mode };
        self.download_file(c, remote_path, local_dir, progress, info, Some(&raw), state).await
    }

    /// A file of a large selection, with what the folder's listing said of it: no STAT, SIZE
    /// or MDTM of its own. A first attempt keeps no partial file; a retry of it goes through
    /// `download_attempt`, which can resume.
    pub(super) async fn download_listed_file(
        &self, remote_path: &str, local_dir: &Path, progress: &Progress, info: DownloadMetadata,
    ) -> Result<PathBuf, OpError> {
        let c = self.conn().await?;
        let mut state = DownloadState::default();
        progress.start_at(0);
        let result = self.download_file(c, remote_path, local_dir, progress, info, None, &mut state).await;
        state.after(&result, progress).await;
        result
    }

    /// `raw`: the file's own STAT, for the revision a resume is checked against. Without it
    /// (a listed file) SIZE isn't asked either, and the listing's size only shows progress.
    #[allow(clippy::too_many_arguments)]
    async fn download_file(
        &self, mut c: Conn<'_>, remote_path: &str, local_dir: &Path, progress: &Progress, info: DownloadMetadata,
        raw: Option<&Raw>, state: &mut DownloadState,
    ) -> Result<PathBuf, OpError> {
        progress.check()?;
        let name = local_file_name(file_name(remote_path));
        let revision = match raw {
            Some(raw) if state.keep => Self::download_revision(&mut c, remote_path, raw).await?,
            _ => None,
        };
        // SIZE describes a binary transfer's actual bytes; listing sizes may be estimates.
        let size = match (&revision, raw) {
            (Some(revision), _) => Some(revision.size),
            (None, Some(_)) => c.download_size(remote_path).await?,
            (None, None) => None,
        };
        progress.total.store(size.or(info.size).unwrap_or(0), Ordering::Relaxed);
        let keep = state.keep;
        if let Some(partial) = state.reusable(local_dir, "ftp", remote_path, revision.as_ref())
            && let Some(size) = size
            && let Some((start, overlap)) = partial.overlap(true).await?
            && let Ok(start) = usize::try_from(start)
        {
            let offset = partial.length;
            match c.start_download_raw(remote_path, start).await {
                Ok(mut input) => {
                    if ftp_overlap(&mut input, &overlap, remote_path, progress).await? {
                        partial.position(offset).await?;
                        progress.start_at(offset);
                        let (output, local) = partial.writer();
                        let result = receive(&mut c, input, output, remote_path, local, progress, Some(size), true).await;
                        if matches!(result, Ok(true)) {
                            // The connection is free for the next file while this one syncs.
                            drop(c);
                            return state.finish(info.mode, progress).await;
                        }
                        // Until RETR ends at the expected size, a matching overlap could be a
                        // coincidence on a server that ignored REST. Keep the known prefix only.
                        partial.position(offset).await?;
                        progress.start_at(offset);
                        result?;
                    }
                }
                // REST refused, or RETR from there: download it all instead.
                Err(FtpError::UnexpectedResponse(reply)) if reply.status != Status::NotAvailable => {}
                Err(e) => return Err(ftp_error(e).at(remote_path)),
            }
            // Some servers retain the restart marker when a resumed RETR fails. Use a
            // clean control connection before requesting a fresh transfer.
            c.keep = false;
            drop(c);
            c = self.conn().await?;
            progress.start_at(0);
        }
        // Opened on the server before anything is created here: no access, no file.
        let input = c.start_download(remote_path, 0).await?;
        let partial = state.reserve(local_dir, &name, "ftp", remote_path, revision).await?;
        let (output, local) = partial.writer();
        let result = receive(&mut c, input, output, remote_path, local, progress, size, false).await;
        if keep && result.as_ref().is_err_and(|e| !matches!(e.kind, ErrorKind::Canceled | ErrorKind::Local)) {
            partial.checkpoint(progress).await?;
        }
        result?;
        if size.is_some_and(|size| progress.completed() < size) {
            partial.checkpoint(progress).await?;
            return Err(OpError::new(ErrorKind::Connection, "The file ended before its reported size").at(remote_path));
        }
        drop(c);
        if let Some(origin) = &mut state.origin {
            origin.note("", "", info.mode);
        }
        state.finish(info.mode, progress).await
    }

    /// LIST's times may be rounded or inferred. Ask for the file's actual size and
    /// modification time when they weren't both supplied by MLST.
    async fn download_revision(c: &mut Conn<'_>, path: &str, raw: &Raw) -> Result<Option<Revision>, OpError> {
        let (size, modified) = if let (Some(size), Some(modified)) = (raw.size, raw.modified) {
            (size, modified)
        } else {
            let size = timed(c.size(path)).await;
            let Some(size) = revision_fact(c, size, path)? else { return Ok(None) };
            // The library's MDTM method drops fractional seconds, which are useful for
            // telling two versions of the same size apart.
            let modified = timed(c.custom_command(format!("MDTM {path}"), &[Status::File])).await;
            let Some(reply) = revision_fact(c, modified, path)? else { return Ok(None) };
            let Some(modified) = ftp_time(&reply_text(&reply)) else { return Ok(None) };
            (size as u64, modified)
        };
        let modified = modified.and_utc();
        Ok(Some(Revision { size, modified: (modified.timestamp(), modified.timestamp_subsec_nanos()) }))
    }

    async fn download_dir(
        &self, remote_path: &str, local_dir: &Path, name: &str, progress: &Progress, origin: Option<&mut Origin>,
    ) -> Result<PathBuf, OpError> {
        // Walk first: an unreadable folder fails before anything is written, and the
        // progress bar knows the total. Each listing holds one pool connection at a time.
        let (dirs, raws) = walk_download_dirs(progress, MAX_CONNECTIONS, |rel| async move {
            let mut c = self.conn().await?;
            let dir = if rel.is_empty() { remote_path.to_string() } else { join(remote_path, &rel) };
            let result = timed(c.cwd(dir.as_str())).await;
            c.settle(result).map_err(|err| ftp_error(err).at(&dir))?;
            // PWD is only needed to show the resolved path in the File Browser. Every
            // job here uses an absolute path, even when the previous listing followed a link.
            let (mut raws, _) = self.list_current_on(&mut c, &dir).await?;
            // A link to a folder isn't followed: one to a folder above it would never end. Where
            // LIST can't tell, a folder is taken for one, rather than left out unseen.
            if self.features.mlsd && raws.iter().any(|raw| raw.seen == Seen::Dir) {
                match self.list_lines(&mut c, &dir).await {
                    Ok(lines) => drop(mark_links(&mut raws, &lines)),
                    Err(err) if err.kind == ErrorKind::Connection => return Err(err),
                    Err(err) => log::debug!("LIST of {dir}, to tell links from folders: {err}"),
                }
            }
            let mut children = Vec::with_capacity(raws.len());
            for mut raw in raws {
                progress.check()?;
                let child = join(&rel, &raw.name);
                if raw.seen == Seen::Link {
                    raw.seen = match self.follow_on(&mut c, &join(&dir, &raw.name)).await? {
                        Seen::Dir => continue,
                        seen => seen,
                    };
                }
                match raw.seen {
                    Seen::Dir => children.push((child, None)),
                    Seen::File => children.push((child, Some((raw.size.unwrap_or(0), raw.mode)))),
                    Seen::Link | Seen::Other => {}
                }
            }
            Ok(children)
        }).await?;
        let mut files = Vec::with_capacity(raws.len());
        let mut modes = std::collections::HashMap::new();
        for (rel, (size, mode)) in raws {
            if let Some(mode) = mode {
                modes.insert(rel.clone(), mode);
            }
            files.push((rel, size));
        }
        // Sizes as the server says: added up without overflowing.
        progress.total.store(files.iter().fold(0u64, |sum, (_, size)| sum.saturating_add(*size)), Ordering::Relaxed);
        tokio::fs::create_dir_all(local_dir).await.map_err(|e| OpError::local(&e, local_dir))?;
        let (target, partial, _) = reserve_local(local_dir, name, true).await?;
        let result = async {
            let (local_dirs, local_files) = map_download_names(&dirs, &files, ignores_case(&partial));
            if let Some(origin) = origin {
                local_dirs.iter().for_each(|(rel, local)| origin.note(local, rel, None));
                local_files.iter().for_each(|(rel, local, _)| origin.note(local, rel, modes.get(rel).copied()));
            }
            create_download_dirs(&partial, &local_dirs).await?;
            let (partial, modes) = (&partial, &modes);
            let jobs = local_files
                .into_iter()
                .map(|(rel, local_rel, _)| async move {
                    let mut c = self.conn().await?;
                    progress.check()?;
                    let remote = join(remote_path, &rel);
                    let local = join_rel(partial, &local_rel);
                    let input = c.start_download(&remote, 0).await?;
                    let mut output = create_download_file(&local).await?;
                    receive(&mut c, input, &mut output, &remote, &local, progress, None, false).await?;
                    drop(c);
                    output.flush().await.map_err(|e| OpError::local(&e, &local))?;
                    drop(output);
                    set_local_mode(&local, modes.get(&rel).copied()).await;
                    Ok(())
                });
            all(jobs, MAX_CONNECTIONS * 2).await?;
            finish_local(partial, &target).await
        }
        .await;
        if result.is_err() {
            super::discard_partial_folder(partial).await;
        }
        result
    }

    // ---- uploads ------------------------------------------------------------------------

    fn claim_upload(&self, target: &str, name: &str, remote_dir: &str) -> Result<UploadClaim<'_>, OpError> {
        let mut set = self.uploading.lock().unwrap_or_else(|e| e.into_inner());
        if !set.insert(target.to_string()) {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{name}\" is already being uploaded to {remote_dir}")));
        }
        Ok(UploadClaim { set: &self.uploading, path: target.to_string() })
    }

    /// Upload a local file or folder into `remote_dir` as `name` (see `Sftp::upload`).
    pub async fn upload(&self, local: &Path, remote_dir: &str, name: &str, replace: bool, progress: &Progress) -> Result<String, OpError> {
        self.upload_from(local, remote_dir, name, replace, progress, None).await
    }

    /// Upload `local`, with the names it has at its `origin` if it came from one (see
    /// `Sftp::upload_from`). FTP has no standard way to set permissions.
    pub(super) async fn upload_from(
        &self, local: &Path, remote_dir: &str, name: &str, replace: bool, progress: &Progress, origin: Option<&Origin>,
    ) -> Result<String, OpError> {
        let target = join(remote_dir, name);
        let _claim = self.claim_upload(&target, name, remote_dir)?;
        let walk = local.to_path_buf();
        let walk_fut = async move {
            tokio::task::spawn_blocking(move || plan_local_checked(&walk))
                .await
                .map_err(|err| OpError::new(ErrorKind::Other, format!("Stopped unexpectedly: {err}")))?
        };
        let stat_fut = async {
            let mut c = self.conn().await?;
            self.stat_on(&mut c, &target).await
        };
        let (walk_res, stat_res) = tokio::join!(walk_fut, stat_fut);
        let (plan, unread) = walk_res?;
        progress.total.store(plan.iter().map(|(_, size)| size.unwrap_or(0)).sum(), Ordering::Relaxed);
        let existing = stat_res?;
        if existing.is_some() && !replace {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{name}\" already exists in {remote_dir}")));
        }
        if let (Some(_), Some(unread)) = (&existing, &unread) {
            return Err(unread_error(name, unread));
        }
        // Its own partial: another window's or tab's upload of the same name (which this
        // connection's claim doesn't see) writes to another.
        let partial = copy_partial_path(&target, &crate::model::new_id());
        let remote_of = |rel: &str| if rel.is_empty() { partial.clone() } else { join(&partial, origin.map_or(rel, |origin| origin.name(rel))) };
        let result = async {
            // Folders first, a level at a time (each needs its parent), in parallel across the
            // connection pool, then the files.
            let mut folders: Vec<&str> = plan.iter().filter(|(_, size)| size.is_none()).map(|(rel, _)| rel.as_str()).collect();
            folders.sort_by_key(|rel| depth(rel));
            for level in folders.chunk_by(|a, b| depth(a) == depth(b)) {
                progress.check()?;
                let jobs: Vec<_> = level
                    .iter()
                    .map(|rel| {
                        let remote = remote_of(rel);
                        async move {
                            progress.check()?;
                            let mut c = self.conn().await?;
                            let result = timed(c.mkdir(remote.as_str())).await;
                            c.settle(result).map_err(|err| ftp_error(err).at(&remote))
                        }
                    })
                    .collect();
                all(jobs, MAX_CONNECTIONS).await?;
            }
            let jobs: Vec<_> = plan
                .iter()
                .filter_map(|(rel, size)| size.map(|size| (rel, size)))
                .map(|(rel, size)| {
                    let remote = remote_of(rel);
                    async move {
                        let mut c = self.conn().await?;
                        progress.check()?;
                        let local_path = join_rel(local, rel);
                        let mut input = tokio::fs::File::open(&local_path).await.map_err(|e| OpError::local(&e, &local_path))?;
                        let result = timed(c.put_with_stream(remote.as_str())).await;
                        let output = c.settle(result).map_err(|err| ftp_error(err).at(remote_dir))?;
                        send(&mut c, &mut input, output, &local_path, &remote, Some(size), progress).await
                    }
                })
                .collect();
            all(jobs, MAX_CONNECTIONS).await?;
            progress.check()?;
            if existing.is_none() {
                let mut c = self.conn().await?;
                // Most servers' RNTO replaces what is there: something put there meanwhile
                // (from another window) is kept unless replacing was asked for.
                if !replace && self.stat_on(&mut c, &target).await?.is_some() {
                    return Err(OpError::new(ErrorKind::Exists, format!("\"{name}\" already exists in {remote_dir}")));
                }
                Self::rename_on(&mut c, &partial, &target).await.map_err(|err| err.at(&target))?;
                return Ok(target.clone());
            }
            let put_in = async {
                let mut c = self.conn().await?;
                Self::rename_on(&mut c, &partial, &target).await
            };
            self.replace_existing(&target, put_in).await?;
            Ok(target.clone())
        }
        .await;
        if result.is_err() {
            let _ = self.remove(&partial).await;
        }
        result
    }
}

/// How many connections deleting `count` things uses. Opening one costs several round trips, as
/// many as deleting that many files, so a few are deleted on the connection already open.
fn deletes_at_once(count: usize) -> usize {
    (count / 8).clamp(1, MAX_CONNECTIONS)
}

fn revision_fact<T>(c: &mut Conn<'_>, result: FtpResult<T>, path: &str) -> Result<Option<T>, OpError> {
    match c.settle(result) {
        Ok(value) => Ok(Some(value)),
        Err(FtpError::UnexpectedResponse(reply)) if reply.status != Status::NotAvailable => Ok(None),
        Err(FtpError::BadResponse) => Ok(None),
        Err(e) => Err(ftp_error(e).at(path)),
    }
}

async fn ftp_overlap(input: &mut DataStream, expected: &[u8], remote: &str, progress: &Progress) -> Result<bool, OpError> {
    let mut buf = vec![0; expected.len()];
    let mut remaining = expected;
    while !remaining.is_empty() {
        let n = read_data(input, &mut buf[..remaining.len()], remote, progress).await?;
        if n == 0 || !remaining.starts_with(&buf[..n]) {
            return Ok(false);
        }
        remaining = &remaining[n..];
    }
    Ok(true)
}


/// Send an upload's data from `input`, then read the server's word that it has it all.
async fn send(
    c: &mut Conn<'_>,
    input: &mut tokio::fs::File,
    mut output: suppaftp::tokio::TransferStream<suppaftp::tokio::AsyncRustlsStream>,
    local: &Path,
    remote: &str,
    size: Option<u64>,
    progress: &Progress,
) -> Result<(), OpError> {
    let mut buf = vec![0u8; transfer_buf_len(size, CHUNK)];
    loop {
        progress.check()?;
        let n = input.read(&mut buf).await.map_err(|e| OpError::local(&e, local))?;
        if n == 0 {
            break;
        }
        tokio::time::timeout(COMMAND_TIMEOUT, output.write_all(&buf[..n]))
            .await
            .map_err(|_| OpError::new(ErrorKind::Connection, "The server stopped responding"))?
            .map_err(|err| ftp_error(FtpError::ConnectionError(err)).at(remote))?;
        progress.add(n as u64);
    }
    let result = timed(output.finish()).await;
    c.settle(result).map_err(|err| ftp_error(err).at(remote))
}

// ---- errors -----------------------------------------------------------------------------

/// The server's reply without its code: "550 No such file." is "No such file.".
pub fn reply_text(reply: &suppaftp::types::Response) -> String {
    let body = String::from_utf8_lossy(&reply.body);
    let lines: Vec<&str> = body
        .lines()
        .map(|line| {
            let line = line.trim();
            let bytes = line.as_bytes();
            if bytes.len() >= 4 && bytes[..3].iter().all(u8::is_ascii_digit) && matches!(bytes[3], b' ' | b'-') {
                line[4..].trim()
            } else {
                line
            }
        })
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() { format!("reply {}", reply.status.code()) } else { lines.join(" ") }
}

/// A reply that says the path isn't there (rather than that it can't be had).
fn is_missing(reply: &suppaftp::types::Response) -> bool {
    let text = reply_text(reply).to_lowercase();
    matches!(reply.status, Status::FileUnavailable | Status::RequestFileActionIgnored)
        && !text.contains("permission")
        && !text.contains("denied")
        && !text.contains("not allowed")
}

fn reply_error(reply: &suppaftp::types::Response) -> OpError {
    let text = reply_text(reply);
    match reply.status {
        Status::FileUnavailable | Status::RequestFileActionIgnored => {
            let error = OpError::from_message(&text);
            if error.kind == ErrorKind::Other && is_missing(reply) && text.to_lowercase().contains("not found") {
                OpError::not_found()
            } else {
                error
            }
        }
        Status::ExceededStorage | Status::RequestedActionNotTaken => OpError::new(ErrorKind::Other, "No space left on the server"),
        Status::NotAvailable | Status::CannotOpenDataConnection | Status::TransferAborted => OpError::new(ErrorKind::Connection, text),
        Status::BadCommand | Status::NotImplemented | Status::NotImplementedParameter | Status::CommandNotImplemented => {
            OpError::new(ErrorKind::Unsupported, "The server doesn't support this")
        }
        Status::NotLoggedIn => OpError::new(ErrorKind::PermissionDenied, text),
        _ => OpError::new(ErrorKind::Other, text),
    }
}

fn ftp_error(err: FtpError) -> OpError {
    match err {
        FtpError::UnexpectedResponse(reply) => reply_error(&reply),
        FtpError::ConnectionError(err) if err.kind() == std::io::ErrorKind::TimedOut => {
            OpError::new(ErrorKind::Connection, "The server stopped responding")
        }
        FtpError::ConnectionError(err) if err.kind() == std::io::ErrorKind::FileTooLarge => {
            OpError::new(ErrorKind::Other, super::download_watch::TOO_MANY_ITEMS)
        }
        FtpError::ConnectionError(_) => OpError::connection(),
        FtpError::DataConnectionAlreadyOpen => OpError::new(ErrorKind::Connection, err.to_string()),
        FtpError::SecureError(why) => {
            let kind = if tls_transport_error(&why) { ErrorKind::Connection } else { ErrorKind::Other };
            OpError::new(kind, format!("TLS failed: {why}"))
        }
        err => OpError::new(ErrorKind::Other, describe(&err)),
    }
}

fn refusal_error(refusal: Refusal) -> OpError {
    match refusal {
        Refusal::Unreachable(why) | Refusal::Busy(why) => OpError::new(ErrorKind::Connection, why),
        Refusal::Untrusted(_) => OpError::new(ErrorKind::Other, "The server's certificate changed. Reconnect to check it."),
        refusal => OpError::new(ErrorKind::Other, refusal.to_string()),
    }
}

/// suppaftp stringifies TLS handshake I/O errors. Match transport failures that are
/// distinguishable from a rejected certificate or other TLS protocol error.
fn tls_transport_error(why: &str) -> bool {
    let why = why.to_ascii_lowercase();
    ["connection reset", "connection aborted", "broken pipe", "timed out", "tls handshake eof", "unexpected end of file"]
        .iter().any(|message| why.contains(message))
}

/// An error worded for the user.
fn describe(err: &FtpError) -> String {
    match err {
        FtpError::UnexpectedResponse(reply) => reply_text(reply),
        FtpError::ConnectionError(err) => err.to_string(),
        FtpError::BadResponse => "The server's reply couldn't be read".into(),
        err => err.to_string(),
    }
}

// ---- listings ---------------------------------------------------------------------------

impl Raw {
    fn unknown(name: &str, seen: Seen) -> Self {
        Self { name: name.to_string(), seen, size: None, mtime: None, modified: None, mode: None, uid: None, gid: None, access: Access::UNKNOWN }
    }

    /// The entry in folder `dir`; `link`: it was listed as a symlink, now followed.
    fn entry(self, dir: &str, link: bool) -> Entry {
        let kind = match self.seen {
            Seen::Dir => Kind::Dir,
            Seen::File => Kind::File,
            Seen::Link | Seen::Other => Kind::Other,
        };
        let kind_bits = if link {
            S_IFLNK
        } else {
            match kind {
                Kind::Dir => S_IFDIR,
                Kind::File => S_IFREG,
                Kind::Other => 0,
            }
        };
        Entry {
            path: join(dir, &self.name),
            name: self.name,
            kind,
            link,
            broken_link: false,
            size: if kind == Kind::Dir { None } else { self.size },
            mtime: self.mtime,
            mode: self.mode.map(|mode| mode | kind_bits),
            uid: self.uid,
            gid: self.gid,
            access: self.access,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MlsxKind {
    Dir,
    Cdir,
    Pdir,
    File,
    Link,
    Other,
}

const PERM_R: u8 = 1 << 0;
const PERM_W: u8 = 1 << 1;
const PERM_L: u8 = 1 << 2;
const PERM_E: u8 = 1 << 3;
const PERM_C: u8 = 1 << 4;
const PERM_M: u8 = 1 << 5;

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn parse_mlsx_kind(value: &str) -> MlsxKind {
    if value.eq_ignore_ascii_case("dir") {
        MlsxKind::Dir
    } else if value.eq_ignore_ascii_case("cdir") {
        MlsxKind::Cdir
    } else if value.eq_ignore_ascii_case("pdir") {
        MlsxKind::Pdir
    } else if value.eq_ignore_ascii_case("file") {
        MlsxKind::File
    } else if starts_with_ignore_ascii_case(value, "os.unix=slink") || starts_with_ignore_ascii_case(value, "os.unix=symlink") {
        MlsxKind::Link
    } else {
        MlsxKind::Other
    }
}

fn parse_mlsx_perm(value: &str) -> u8 {
    let mut bits = 0u8;
    for b in value.bytes() {
        match b.to_ascii_lowercase() {
            b'r' => bits |= PERM_R,
            b'w' => bits |= PERM_W,
            b'l' => bits |= PERM_L,
            b'e' => bits |= PERM_E,
            b'c' => bits |= PERM_C,
            b'm' => bits |= PERM_M,
            _ => {}
        }
    }
    bits
}

/// An MLSD or MLST line's facts (RFC 3659), parsed without intermediate allocations.
#[derive(Debug, Default)]
struct Facts<'a> {
    name: &'a str,
    kind: Option<MlsxKind>,
    size: Option<u64>,
    modified: Option<chrono::NaiveDateTime>,
    perm: Option<u8>,
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
}

/// `type=file;size=12;modify=20240102030405; name.txt`: the facts, then a space and the name
/// (which may have spaces and semicolons of its own).
fn mlsx_facts(line: &str) -> Option<Facts<'_>> {
    let line = line.trim_end_matches(['\r', '\n']);
    let (facts, name) = line.split_once(' ')?;
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let mut out = Facts { name, ..Facts::default() };
    for fact in facts.split(';').filter(|f| !f.is_empty()) {
        let Some((key, value)) = fact.split_once('=') else { continue };
        if key.eq_ignore_ascii_case("type") {
            out.kind = Some(parse_mlsx_kind(value));
        } else if key.eq_ignore_ascii_case("size") || key.eq_ignore_ascii_case("sizd") {
            out.size = value.parse().ok();
        } else if key.eq_ignore_ascii_case("modify") {
            out.modified = ftp_time(value);
        } else if key.eq_ignore_ascii_case("perm") {
            out.perm = Some(parse_mlsx_perm(value));
        } else if key.eq_ignore_ascii_case("unix.mode") {
            out.mode = u32::from_str_radix(value, 8).ok().map(|m| m & 0o7777);
        } else if key.eq_ignore_ascii_case("unix.uid") || key.eq_ignore_ascii_case("unix.owner") {
            out.uid = value.parse().ok().or(out.uid);
        } else if key.eq_ignore_ascii_case("unix.gid") || key.eq_ignore_ascii_case("unix.group") {
            out.gid = value.parse().ok().or(out.gid);
        }
    }
    Some(out)
}

/// MLST's one line about a path, as a [`Raw`] named by its last part.
fn parse_mlsx(line: &str) -> Option<Raw> {
    let mut facts = mlsx_facts(line.trim_start())?;
    facts.name = file_name(facts.name);
    let seen = facts.seen();
    // MLST of a folder says "cdir" for it.
    let mut raw = facts.raw().unwrap_or_else(|| Raw::unknown("", Seen::Dir));
    if raw.name.is_empty() {
        raw.seen = seen.unwrap_or(Seen::Dir);
    }
    Some(raw)
}

impl Facts<'_> {
    fn seen(&self) -> Option<Seen> {
        let kind = self.kind?;
        Some(match kind {
            MlsxKind::Dir | MlsxKind::Cdir | MlsxKind::Pdir => Seen::Dir,
            MlsxKind::File => Seen::File,
            MlsxKind::Link => Seen::Link,
            MlsxKind::Other => Seen::Other,
        })
    }

    /// What the user may do with it, from `perm`: for a folder, `l` lists it, `e` enters it,
    /// `c` and `m` create in it; for a file, `r` reads it and `w` writes it.
    fn access(&self, is_dir: bool) -> Access {
        let Some(perm) = self.perm else { return Access::UNKNOWN };
        let has = |bit: u8| if perm & bit != 0 { Allowed::Yes } else { Allowed::No };
        if is_dir {
            let write = if perm & (PERM_C | PERM_M) != 0 { Allowed::Yes } else { Allowed::No };
            Access { read: has(PERM_L), write, exec: has(PERM_E) }
        } else {
            Access { read: has(PERM_R), write: has(PERM_W), exec: Allowed::Unknown }
        }
    }

    /// An entry, unless it is the folder itself or its parent.
    fn raw(&self) -> Option<Raw> {
        if matches!(self.kind, Some(MlsxKind::Cdir | MlsxKind::Pdir)) {
            return None;
        }
        let seen = self.seen().unwrap_or(Seen::File);
        Some(Raw {
            name: self.name.to_string(),
            seen,
            size: self.size,
            mtime: self.modified.and_then(|time| u32::try_from(time.and_utc().timestamp()).ok()),
            modified: self.modified.filter(|_| self.seen() == Some(Seen::File)),
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
            access: self.access(seen == Seen::Dir),
        })
    }
}

/// MLST and MDTM both report UTC time (`YYYYMMDDHHMMSS[.f]`), with optional fractional seconds.
fn ftp_time(value: &str) -> Option<chrono::NaiveDateTime> {
    let bytes = value.as_bytes();
    if bytes.len() < 14 || !bytes[..14].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let d2 = |i: usize| -> u32 { u32::from(bytes[i] - b'0') * 10 + u32::from(bytes[i + 1] - b'0') };
    let year = (d2(0) * 100 + d2(2)) as i32;
    let date = chrono::NaiveDate::from_ymd_opt(year, d2(4), d2(6))?;
    let nanos = match bytes.get(14) {
        None => 0,
        Some(b'.') => {
            let frac = &bytes[15..];
            if frac.is_empty() || !frac.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let mut ns = 0u32;
            let mut scale = 100_000_000u32;
            for &b in frac.iter().take(9) {
                ns += u32::from(b - b'0') * scale;
                scale /= 10;
            }
            ns
        }
        Some(_) => return None,
    };
    let time = chrono::NaiveTime::from_hms_nano_opt(d2(8), d2(10), d2(12), nanos)?;
    Some(chrono::NaiveDateTime::new(date, time))
}

/// Marks the entries of an MLSD listing that the same folder's LIST `lines` show as links.
/// Returns the names LIST shows as folders.
fn mark_links(raws: &mut [Raw], lines: &[String]) -> std::collections::HashSet<String> {
    let mut confirmed_dirs = std::collections::HashSet::new();
    let mut link_names = std::collections::HashSet::new();
    // Only links whose parsed name may not be the whole name (see `cut_link_name`) and
    // non-standard `l...` lines that failed to parse need the fallback substring scan.
    let mut ambiguous_link_lines: Vec<&String> = Vec::new();
    for line in lines {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        // Regular POSIX file lines (the overwhelming majority) can neither confirm a directory
        // nor mark a symlink, so skip parsing them completely.
        if trimmed.as_bytes().first() == Some(&b'-') {
            continue;
        }
        if let Some(parsed) = parse_list_line(trimmed) {
            match parsed.seen {
                Seen::Link => {
                    if cut_link_name(trimmed, &parsed.name) {
                        ambiguous_link_lines.push(line);
                    }
                    link_names.insert(parsed.name);
                }
                Seen::Dir => {
                    confirmed_dirs.insert(parsed.name);
                }
                _ => {}
            }
        } else if trimmed.trim_start().starts_with('l') {
            // Fallback for non-standard `ls -l` symlink lines ListParser couldn't parse.
            ambiguous_link_lines.push(line);
        }
    }
    let mut named = String::new();
    for raw in raws {
        if link_names.contains(&raw.name) {
            raw.seen = Seen::Link;
        } else if !ambiguous_link_lines.is_empty() {
            // A link's name is what comes before " -> " in its LIST line, as far as the
            // parser can tell; a name that itself holds " -> " is cut short there. So a
            // name is found in the line instead, followed by the arrow.
            named.clear();
            named.push(' ');
            named.push_str(&raw.name);
            named.push_str(" -> ");
            if ambiguous_link_lines.iter().any(|line| line.contains(named.as_str())) {
                raw.seen = Seen::Link;
            }
        }
    }
    confirmed_dirs
}

/// Whether `name`, as parsed from a link's LIST `line`, may be only part of the link's name: the
/// parser takes what is before the first " -> ", and drops the white space the name starts with.
fn cut_link_name(line: &str, name: &str) -> bool {
    let Some((before, after)) = line.split_once(" -> ") else { return false };
    // The arrows of "a -> -> b" share a space.
    let another_arrow = after.starts_with("-> ") || after.contains(" -> ");
    another_arrow || before.strip_suffix(name).is_none_or(|rest| rest.trim_end().len() + 1 != rest.len())
}

/// One line of a LIST, in the Unix `ls -l` style or the Windows `dir` style. `None` for lines
/// that are neither (`total 12`), and for `.` and `..`.
fn parse_list_line(line: &str) -> Option<Raw> {
    let line = line.trim_end_matches(['\r', '\n']);
    // `ls` marks permissions that aren't all there is ("-rw-r--r--+" for an ACL, "." for a SELinux
    // context, "@" for extended attributes), which the parser doesn't know.
    let unmarked = match line.as_bytes() {
        [b'-' | b'd' | b'l', rest @ ..] if matches!(rest.get(9..11), Some([b'+' | b'.' | b'@', b' '])) && line.is_char_boundary(10) => {
            Some([&line[..10], &line[11..]].concat())
        }
        _ => None,
    };
    let line = unmarked.as_deref().unwrap_or(line);
    if let Ok(file) = ListParser::parse_posix(line) {
        let name = file.name().to_string();
        if !crate::sftp::one_name(&name) {
            return None;
        }
        let seen = if file.is_symlink() {
            Seen::Link
        } else if file.is_directory() {
            Seen::Dir
        } else if line.starts_with(['-', 'f']) {
            Seen::File
        } else {
            Seen::Other
        };
        let mut mode = 0;
        for (shift, who) in [(6, PosixPexQuery::Owner), (3, PosixPexQuery::Group), (0, PosixPexQuery::Others)] {
            mode |= (u32::from(file.can_read(who)) << 2 | u32::from(file.can_write(who)) << 1 | u32::from(file.can_execute(who))) << shift;
        }
        return Some(Raw { name, seen, size: Some(file.size() as u64), mtime: list_time(file.modified()), mode: Some(mode), uid: file.uid(), gid: file.gid(), access: Access::UNKNOWN, modified: None });
    }
    let file = ListParser::parse_dos(line).ok()?;
    let name = file.name().to_string();
    if !crate::sftp::one_name(&name) {
        return None;
    }
    let seen = if file.is_directory() { Seen::Dir } else { Seen::File };
    Some(Raw { name, seen, size: (seen == Seen::File).then_some(file.size() as u64), mtime: list_time(file.modified()), ..Raw::unknown("", seen) })
}

fn list_time(time: std::time::SystemTime) -> Option<u32> {
    let secs = time.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    (secs > 0).then(|| u32::try_from(secs).ok()).flatten()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod failure_tests;
