//! SFTP on an SSH connection: listing, file operations and transfers.
//!
//! A Files Session's browser opens its SFTP channels on the Session's own connection, signed
//! in without a shell (see `ssh::Command::OpenSftp` and `ssh::Target::files_only`). Everything
//! here runs on the SSH runtime; the UI awaits the handles [`spawn`] returns.
//!
//! Transfers never leave a misleading file behind. A download is written to a partial file
//! next to its destination and only renamed into place once every byte has arrived. A failed
//! Transfer can keep a single file's partial until retry or dismissal. The remote file is
//! opened before anything is created locally, so a permission error never produces an empty
//! file. Uploads work the same way on the server, as do copies on the server.
//!
//! Downloads and uploads go through a second SFTP channel, issuing the reads and writes
//! themselves so they can keep as much on its way as the link carries without a queue building
//! up in front of the terminal's keystrokes or their echoes (see [`flow`]).

mod download;
mod download_watch;
mod flow;
pub mod ftp;
pub mod listings;
#[cfg(test)]
mod download_tests;
#[cfg(test)]
mod listing_tests;
#[cfg(test)]
mod upload_tests;

pub use download::DownloadRetry;
use download::{DownloadState, Origin, Revision};
use russh_sftp::client::rawsession::Limits;
use std::future::Future;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures::{StreamExt as _, TryStreamExt as _};
use russh::ChannelMsg;
use russh::client::Handle;
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::session::ssh::{self, Client};

use download_watch::{ReceiveActivity, Watched};

/// Suffix of files and folders still being transferred.
pub const PARTIAL_SUFFIX: &str = ".komando-part";

/// How uploads and copies create the files they write: always a new file (`EXCLUDE` is
/// O_EXCL). Every such path is a partial file just removed or inside a folder just created,
/// so it never exists, unless someone else on the server put it there in between: a symlink
/// planted at the name of an upload's partial (".name.<id>.komando-part" in a shared folder
/// such as /tmp) would otherwise have the upload truncate and overwrite the file it
/// points to, with the user's permissions.
const NEW_REMOTE_FILE: OpenFlags = OpenFlags::CREATE.union(OpenFlags::EXCLUDE).union(OpenFlags::WRITE);
/// Write buffer for local download files: coalesces smaller network chunks (such as 16 KiB TLS
/// records or slow-start SFTP reads) into larger disk writes.
pub(super) const WRITE_BUF: usize = 512 * 1024;

/// Buffer size for a file transfer: large enough for throughput without allocating hundreds of KiB
/// per file when transferring many small files.
pub(super) fn transfer_buf_len(size: Option<u64>, max: usize) -> usize {
    size.map_or(max, |s| s.clamp(4096, max as u64) as usize)
}

/// Read and write requests one file keeps in flight, of up to [`REQUEST_KIB`] each.
/// Throughput is what is in flight per round trip, so a distant server needs many; but on a
/// slow link the last ones queue behind the others and must still arrive within
/// [`REQUEST_TIMEOUT_SECS`].
const PIPELINE: usize = 16;
/// The largest read or write request: OpenSSH's limit (256 KiB packets, less headers).
const REQUEST_KIB: usize = 255;
/// How long the server may take to answer commands and writes, or a request on the first
/// channel. A request can wait behind up to [`BUDGET_KIB`] of data, 32 s at 256 KiB/s.
const REQUEST_TIMEOUT_SECS: u64 = 60;
/// How long the server may take for each step of starting SFTP: opening the channel, starting
/// SFTP on it, and opening the download channel.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// How many files a folder transfer (or delete) works on at once, and how many files all
/// transfers on one connection have open together. Each file costs a few round trips of its
/// own (open, read, close) that one at a time would wait out back to back; but servers limit
/// open files (OpenSSH fails opens past a few hundred). A server that says how many it allows gets
/// more (see [`files_at_once`]).
const PARALLEL: usize = 32;
/// The most files open together, however many the server allows.
const MOST_PARALLEL: usize = 128;
/// How many requests that hold nothing open on the server are sent at once, such as asking what a
/// link points at.
pub const LOOKUPS: usize = 256;
/// How many selected items are moved or deleted at once. Those under way finish when the job is
/// canceled.
const CHANGES: usize = 128;
/// How many files or empty folders a delete asks the server to remove at once. Those hold nothing
/// open there, unlike transfers.
const DELETES: usize = 256;
/// How many files the server's shell copies at once. Each takes a session on the connection, of
/// which OpenSSH allows ten.
const SHELL_COPIES: u32 = 4;
/// A larger file is copied by the server's shell on its own, as folders are: its disk is what that
/// waits for, not the round trips.
const SMALL_COPY: u64 = 16 * 1024 * 1024;
/// How many bytes all transfers on one connection may have in flight together, in KiB: many
/// small files at once, but large ones two at a time, so however many transfers run, the
/// server answers every request within the timeout on a slow link too. More wait their turn.
const BUDGET_KIB: u32 = 8192;

/// How many files to have open together on a server that allows `open_handles`: a quarter of them,
/// as other channels and programs of the account may need some too.
fn files_at_once(open_handles: Option<u64>) -> usize {
    open_handles.map_or(PARALLEL, |most| usize::try_from(most / 4).unwrap_or(usize::MAX).clamp(PARALLEL, MOST_PARALLEL))
}

/// Run `future` on the SSH runtime. The handle can be awaited from any executor.
pub fn spawn<F>(future: F) -> impl Future<Output = Result<F::Output, OpError>>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handle = ssh::runtime().spawn(future);
    async move { handle.await.map_err(|err| OpError::new(ErrorKind::Other, format!("Stopped unexpectedly: {err}"))) }
}

// ---- errors ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    PermissionDenied,
    NotFound,
    Exists,
    /// The connection dropped or the server stopped answering.
    Connection,
    Canceled,
    /// The server doesn't support what was asked.
    Unsupported,
    /// Reading or writing on this PC failed.
    Local,
    Other,
}

/// Why an operation failed, worded for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpError {
    pub kind: ErrorKind,
    pub message: String,
}

impl OpError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    fn denied() -> Self {
        Self::new(ErrorKind::PermissionDenied, "Permission denied (EACCES)")
    }

    fn not_found() -> Self {
        Self::new(ErrorKind::NotFound, "No such file or directory (ENOENT)")
    }

    pub fn canceled() -> Self {
        Self::new(ErrorKind::Canceled, "Canceled")
    }

    fn connection() -> Self {
        Self::new(ErrorKind::Connection, "Connection lost")
    }

    /// The same error, naming the path it happened on.
    fn at(mut self, path: &str) -> Self {
        if !matches!(self.kind, ErrorKind::Canceled | ErrorKind::Connection) && !self.message.contains(path) {
            self.message = format!("{}: {path}", self.message);
        }
        self
    }

    /// From an error message only (write errors and shell commands give nothing more).
    fn from_message(message: &str) -> Self {
        let lower = message.to_lowercase();
        if lower.contains("permission denied") || lower.contains("operation not permitted") {
            Self::denied()
        } else if lower.contains("no such file") {
            Self::not_found()
        } else if lower.contains("no space") || lower.contains("quota") {
            Self::new(ErrorKind::Other, "No space left on the server")
        } else if message.trim().is_empty() || message.trim() == "Failure" {
            Self::new(ErrorKind::Other, "The server reported a failure")
        } else {
            Self::new(ErrorKind::Other, message.trim().to_string())
        }
    }

    fn local(err: &std::io::Error, path: &Path) -> Self {
        let what = match err.kind() {
            std::io::ErrorKind::PermissionDenied => "Access denied".to_string(),
            std::io::ErrorKind::NotFound => "Not found".to_string(),
            std::io::ErrorKind::StorageFull => "The disk is full".to_string(),
            _ => err.to_string(),
        };
        Self::new(ErrorKind::Local, format!("{what}: {}", path.display()))
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpError {}

impl From<SftpError> for OpError {
    fn from(err: SftpError) -> Self {
        match err {
            SftpError::Status(status) => match status.status_code {
                StatusCode::PermissionDenied => Self::denied(),
                StatusCode::NoSuchFile => Self::not_found(),
                StatusCode::NoConnection | StatusCode::ConnectionLost => Self::connection(),
                StatusCode::OpUnsupported => Self::new(ErrorKind::Unsupported, "The server doesn't support this"),
                StatusCode::Eof => Self::new(ErrorKind::Other, "Unexpected end of file"),
                _ => Self::from_message(&status.error_message),
            },
            SftpError::Timeout => Self::new(ErrorKind::Connection, "The server stopped responding"),
            SftpError::IO(_) => Self::connection(),
            // russh-sftp wakes in-flight requests by dropping their reply senders on EOF.
            SftpError::UnexpectedBehavior(ref why) if matches!(why.as_str(), "session closed" | "sender dropped" | "SendError: channel closed") => {
                Self::connection()
            }
            SftpError::Limited(message) => Self::new(ErrorKind::Other, message),
            other => Self::new(ErrorKind::Other, other.to_string()),
        }
    }
}

// ---- who we are, and what we may do -------------------------------------------------

/// The signed-in user on the server, from `id`. Unknown when `id` couldn't run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub uid: Option<u32>,
    pub name: Option<String>,
    /// Every group the user is in, primary group first, with names where known.
    pub groups: Vec<(u32, Option<String>)>,
}

impl Identity {
    /// Parse `id`'s output: `uid=1000(codex) gid=1000(codex) groups=1000(codex),27(sudo)`.
    pub fn parse_id(output: &str) -> Self {
        fn id_and_name(s: &str) -> Option<(u32, Option<String>)> {
            let (num, rest) = match s.find('(') {
                Some(i) => (&s[..i], Some(&s[i + 1..])),
                None => (s, None),
            };
            let name = rest.and_then(|r| r.strip_suffix(')')).map(str::to_string);
            Some((num.trim().parse().ok()?, name))
        }
        let mut identity = Identity::default();
        for field in output.split_whitespace() {
            let Some((key, value)) = field.split_once('=') else { continue };
            match key {
                "uid" => {
                    if let Some((uid, name)) = id_and_name(value) {
                        identity.uid = Some(uid);
                        identity.name = name;
                    }
                }
                "gid" => {
                    if let Some(group) = id_and_name(value) {
                        identity.groups.retain(|(g, _)| *g != group.0);
                        identity.groups.insert(0, group);
                    }
                }
                "groups" => {
                    for group in value.split(',').filter_map(id_and_name) {
                        if !identity.groups.iter().any(|(g, _)| *g == group.0) {
                            identity.groups.push(group);
                        }
                    }
                }
                _ => {}
            }
        }
        identity
    }

    pub fn group_name(&self, gid: u32) -> Option<&str> {
        self.groups.iter().find(|(g, _)| *g == gid).and_then(|(_, n)| n.as_deref())
    }
}

/// Whether the user may do something: definitely yes, definitely no, or can't tell (no
/// permission bits, or `id` didn't run). Only `No` grays anything out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allowed {
    Yes,
    No,
    Unknown,
}

impl Allowed {
    fn from(bit: bool) -> Self {
        if bit { Allowed::Yes } else { Allowed::No }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub read: Allowed,
    pub write: Allowed,
    pub exec: Allowed,
}

impl Access {
    pub const UNKNOWN: Access = Access { read: Allowed::Unknown, write: Allowed::Unknown, exec: Allowed::Unknown };
}

/// What `identity` may do with a file of this mode and owner, by the Unix permission bits.
/// ACLs and similar can grant more, so a "no" here means "appears not to".
pub fn access(identity: &Identity, mode: Option<u32>, uid: Option<u32>, gid: Option<u32>, is_dir: bool) -> Access {
    let (Some(me), Some(mode)) = (identity.uid, mode) else { return Access::UNKNOWN };
    if me == 0 {
        // root reads and writes anything; it may execute a file only if some x bit is set.
        let exec = if is_dir { Allowed::Yes } else { Allowed::from(mode & 0o111 != 0) };
        return Access { read: Allowed::Yes, write: Allowed::Yes, exec };
    }
    let Some(owner) = uid else { return Access::UNKNOWN };
    let bits = if owner == me {
        (mode >> 6) & 0o7
    } else {
        match gid {
            Some(gid) if identity.groups.iter().any(|(g, _)| *g == gid) => (mode >> 3) & 0o7,
            Some(_) => mode & 0o7,
            None => return Access::UNKNOWN,
        }
    };
    Access { read: Allowed::from(bits & 0o4 != 0), write: Allowed::from(bits & 0o2 != 0), exec: Allowed::from(bits & 0o1 != 0) }
}

// ---- entries --------------------------------------------------------------------------

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;

fn is_dir_mode(mode: Option<u32>) -> bool {
    mode.is_some_and(|m| m & S_IFMT == S_IFDIR)
}

fn is_link_mode(mode: Option<u32>) -> bool {
    mode.is_some_and(|m| m & S_IFMT == S_IFLNK)
}

/// A device, pipe or socket. Opened like a file, it may never end or never answer.
fn is_special(mode: Option<u32>) -> bool {
    mode.is_some_and(|m| !matches!(m & S_IFMT, 0 | S_IFREG | S_IFDIR | S_IFLNK))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// Devices, sockets, pipes: listed, not transferred.
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    /// What it is, following a symlink.
    pub kind: Kind,
    pub link: bool,
    /// A symlink whose target can't be read (missing, or no permission).
    pub broken_link: bool,
    pub size: Option<u64>,
    /// Seconds since the Unix epoch.
    pub mtime: Option<u32>,
    /// Mode bits as listed (a symlink shows as `l`).
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// What the signed-in user may do with it (with the link's target).
    pub access: Access,
}

impl Entry {
    fn from_attrs(dir: &str, name: String, attrs: &FileAttributes, target: Option<&FileAttributes>, identity: &Identity) -> Self {
        let link = is_link_mode(attrs.permissions);
        let effective = target.unwrap_or(attrs);
        let kind = if link && target.is_none() {
            Kind::Other
        } else if is_dir_mode(effective.permissions) {
            Kind::Dir
        } else if effective.permissions.is_none_or(|m| m & S_IFMT == S_IFREG) {
            Kind::File
        } else {
            Kind::Other
        };
        let access = if link && target.is_none() {
            Access::UNKNOWN
        } else {
            access(identity, effective.permissions, effective.uid, effective.gid, kind == Kind::Dir)
        };
        Entry {
            path: join(dir, &name),
            name,
            kind,
            link,
            broken_link: link && target.is_none(),
            size: if kind == Kind::Dir { None } else { effective.size },
            mtime: effective.mtime,
            mode: attrs.permissions,
            uid: effective.uid,
            gid: effective.gid,
            access,
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('.')
    }

    /// The main action is definitely denied: listing a folder, reading a file.
    pub fn locked(&self) -> bool {
        match self.kind {
            Kind::Dir => self.access.read == Allowed::No || self.access.exec == Allowed::No,
            Kind::File => self.access.read == Allowed::No,
            Kind::Other => false,
        }
    }

    pub fn mode_string(&self) -> String {
        self.mode.map(mode_string).unwrap_or_else(|| "?".into())
    }
}

/// `drwxr-xr-x`, as `ls -l` shows it.
pub fn mode_string(mode: u32) -> String {
    let kind = match mode & S_IFMT {
        S_IFDIR => 'd',
        S_IFLNK => 'l',
        0o020000 => 'c',
        0o060000 => 'b',
        0o010000 => 'p',
        0o140000 => 's',
        _ => '-',
    };
    let mut s = String::with_capacity(10);
    s.push(kind);
    for (shift, special, special_char) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = (mode >> shift) & 0o7;
        s.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        s.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        let x = bits & 0o1 != 0;
        s.push(match (mode & special != 0, x) {
            (true, true) => special_char,
            (true, false) => special_char.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    s
}

/// A folder's contents, and what the user may do in the folder itself.
#[derive(Clone, Debug)]
pub struct Listing {
    /// The canonical path (symlinks and `..` resolved).
    pub path: String,
    pub entries: Vec<Entry>,
    pub access: Access,
}

// ---- remote paths ---------------------------------------------------------------------

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// The folder containing `path`; `None` for the root.
pub fn parent(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".into()),
        Some(i) => Some(trimmed[..i].to_string()),
        None => None,
    }
}

pub fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// Breadcrumb segments: (name, full path), starting with the root ("/", "/").
pub fn segments(path: &str) -> Vec<(String, String)> {
    let mut out = vec![("/".to_string(), "/".to_string())];
    let mut full = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        full.push('/');
        full.push_str(part);
        out.push((part.to_string(), full.clone()));
    }
    out
}

/// Quote for the account's login shell, which runs the commands Komando sends: POSIX shells,
/// and fish too. In fish, `\'` and `\\` are escapes even inside single quotes, so a name ending in
/// a backslash would end the quoting early there; with `rm -rf` that would remove something else.
/// Quotes and backslashes are each written outside the quotes, escaped, which every one of
/// them reads the same way.
pub fn shell_quote(s: &str) -> String {
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('\'');
    for c in s.chars() {
        match c {
            '\'' => quoted.push_str("'\\''"),
            '\\' => quoted.push_str("'\\\\'"),
            c => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// "name (2).ext": a name not in `taken`, keeping the extension.
pub fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    // Hidden files (".bashrc") and names without a dot have no extension.
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..).map(|n| format!("{stem} ({n}){ext}")).find(|candidate| !taken(candidate)).expect("some name is free")
}

/// The local name for a remote one. Windows needs it made safe (see `windows_file_name`);
/// Linux and macOS take nearly any name, so it is kept as the server sent it.
pub fn local_file_name(name: &str) -> String {
    if cfg!(windows) { windows_file_name(name) } else { unix_file_name(name) }
}

/// A remote name as a Linux or macOS file name. Reject path separators, NULs, control
/// characters, and Unicode bidirectional controls that can disguise a file's extension.
fn unix_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\0') || c.is_control() || is_bidi_control(c) { '_' } else { c })
        .collect();
    if matches!(cleaned.as_str(), "" | "." | "..") { "_".into() } else { cleaned }
}

/// Make a remote name safe as a Windows file name: no forbidden characters, no trailing dots
/// or spaces, no device name ("con.log" becomes "con_.log"), and no bidirectional controls.
fn windows_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() || is_bidi_control(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return "_".into();
    }
    // Windows reads everything before the first dot as the device name, whatever the extension.
    let (stem, ext) = trimmed.split_at(trimmed.find('.').unwrap_or(trimmed.len()));
    if is_device_name(stem) { format!("{stem}_{ext}") } else { trimmed.to_string() }
}

/// Characters that reorder the text around them. In a file name they disguise its type: a
/// server's "invoice\u{202e}fdp.exe" shows in Explorer as "invoiceexe.pdf" but runs as a program.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Names Windows reserves for devices: CON, PRN, AUX, NUL, COM1-9 and LPT1-9 (also with the
/// superscript digits), CONIN$ and CONOUT$. Case doesn't matter, and trailing spaces are ignored.
fn is_device_name(stem: &str) -> bool {
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    match stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) {
        Some(digit) => matches!(digit, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}"),
        None => false,
    }
}

/// The folders (remote path, local path) and the files (with the size) of a folder download.
type DownloadNames = (Vec<(String, String)>, Vec<(String, String, u64)>);

/// Where a folder download puts each remote entry: local names (relative to the download's
/// root, "/" separated) for the folders and for the files.
/// Names that would be the same here ("foo." and "foo" on Windows; "README" and "readme" where
/// `ignores_case`, see [`ignores_case`]) get "name (1)" like a top-level download does, so nothing
/// is ever written over. Entries are handled in a fixed order (shallow first, then by name), so
/// the same listing always gives the same names however it was read.
fn map_download_names(dirs: &[String], files: &[(String, u64)], ignores_case: bool) -> DownloadNames {
    let mut entries: Vec<(&str, Option<u64>)> = dirs
        .iter()
        .filter(|rel| !rel.is_empty())
        .map(|rel| (rel.as_str(), None))
        .chain(files.iter().map(|(rel, size)| (rel.as_str(), Some(*size))))
        .collect();
    entries.sort_by(|a, b| depth(a.0).cmp(&depth(b.0)).then_with(|| a.0.cmp(b.0)));
    // NTFS ignores case: names are compared in upper case, as it does.
    let fold = |name: &str| if ignores_case { name.to_uppercase() } else { name.to_string() };
    let mut local_dirs: std::collections::HashMap<&str, String> = std::collections::HashMap::from([("", String::new())]);
    let mut taken: std::collections::HashMap<String, HashSet<String>> = std::collections::HashMap::new();
    let (mut out_dirs, mut out_files) = (vec![], vec![]);
    for (rel, size) in entries {
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        // Folders are listed before their contents, and sorted by depth: the parent is mapped.
        let parent_local = local_dirs.get(parent).cloned().unwrap_or_default();
        let siblings = taken.entry(parent_local.clone()).or_default();
        let chosen = unique_name(&local_file_name(name), |n| siblings.contains(&fold(n)));
        siblings.insert(fold(&chosen));
        let local = if parent_local.is_empty() { chosen } else { format!("{parent_local}/{chosen}") };
        match size {
            Some(size) => out_files.push((rel.to_string(), local, size)),
            None => {
                local_dirs.insert(rel, local.clone());
                out_dirs.push((rel.to_string(), local));
            }
        }
    }
    (out_dirs, out_files)
}

// ---- progress -------------------------------------------------------------------------

/// Shared between a running transfer and the UI that shows it.
#[derive(Default, Debug)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// Bytes already on disk at the start of this attempt. Speed counts only new bytes.
    resumed: AtomicU64,
    pub cancel: AtomicBool,
    /// Files of this transfer waiting for other transfers on the connection to make room.
    pub waiting: AtomicUsize,
    canceled: tokio::sync::Notify,
}

/// A selection download still reports progress and an outcome for each file or folder.
pub struct DownloadRequest {
    pub id: usize,
    pub path: String,
    pub progress: Arc<Progress>,
    /// The Transfer's own retry state, so a file cut off here resumes when it is retried.
    pub retry: Arc<DownloadRetry>,
}

#[derive(Clone, Copy)]
struct DownloadMetadata {
    size: Option<u64>,
    mode: Option<u32>,
}

impl Progress {
    pub fn completed(&self) -> u64 {
        self.resumed.load(Ordering::Relaxed).saturating_add(self.done.load(Ordering::Relaxed))
    }

    fn start_at(&self, offset: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.resumed.store(offset, Ordering::Relaxed);
    }

    /// Stop here if the transfer was canceled.
    pub fn check(&self) -> Result<(), OpError> {
        if self.cancel.load(Ordering::Acquire) { Err(OpError::canceled()) } else { Ok(()) }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        self.canceled.notify_waiters();
    }

    async fn cancelled(&self) {
        let notified = self.canceled.notified();
        if self.check().is_ok() {
            notified.await;
        }
    }

    fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
}

// ---- the connection -------------------------------------------------------------------

/// A Files browser's way into a Host's files: SFTP on an SSH Session's connection, or an FTP
/// Session's server (ADR 0023). The browser and transfers see the same operations on both.
pub struct Remote {
    backend: Backend,
    /// The folder the browser starts in (the user's home).
    pub home: String,
    /// Where the connection signed in (see [`Endpoint`]).
    pub endpoint: Endpoint,
}

/// Where a connection signed in, as it did rather than as the Library says now: a transfer
/// retries only on a connection to the same place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    /// "user@address:port" of the server, to show.
    pub at: String,
    /// `at` and the Jump Hosts it was reached through ("… via jump@gateway:22"): the same
    /// private address behind another Jump Host is another server.
    pub route: String,
}

impl Endpoint {
    /// From the hops signed in to, the Jump Hosts first and the server last.
    pub fn from_hops(hops: &[String]) -> Self {
        let at = hops.last().cloned().unwrap_or_default();
        let route = hops.iter().rev().cloned().collect::<Vec<_>>().join(" via ");
        Self { at, route }
    }
}

/// A change to items already on the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerOp {
    Copy,
    Move,
    Delete,
}

/// Whether the changes to `items` come out the same in any order: no path among them is in, or the
/// same as, another. Names that differ only in case count as the same, as they may be there.
fn independent(items: &[(String, Option<String>)]) -> bool {
    let mut paths = HashSet::new();
    let all = || items.iter().flat_map(|(from, to)| std::iter::once(from).chain(to));
    all().all(|path| paths.insert(path.to_lowercase()))
        && paths.iter().all(|path| {
            path.match_indices('/').all(|(i, _)| i == 0 || !paths.contains(&path[..i]))
        })
}

enum Backend {
    Sftp(Box<Sftp>),
    Ftp(Arc<ftp::Ftp>),
}

impl Remote {
    /// FTP opens a replacement control connection inside the pool when it needs one.
    pub fn is_connected(&self) -> bool {
        match &self.backend {
            Backend::Sftp(sftp) => {
                !sftp.handle.is_closed()
                    && !sftp.sftp.receive_activity.is_closed()
                    && sftp.paced.get().and_then(Option::as_ref).is_none_or(|channel| !channel.receive_activity.is_closed())
            }
            Backend::Ftp(_) => true,
        }
    }

    /// Release extra idle connections kept by the backend while the browser is hidden.
    pub fn trim_idle(&self) -> bool {
        match &self.backend {
            Backend::Sftp(_) => false,
            Backend::Ftp(ftp) => ftp.trim_idle(),
        }
    }

    pub(crate) fn transport_connected(&self) -> bool {
        match &self.backend {
            Backend::Sftp(sftp) => !sftp.handle.is_closed(),
            Backend::Ftp(_) => true,
        }
    }

    /// SFTP on an SSH Session's connection.
    pub(crate) async fn open(handle: Arc<Handle<Client>>, endpoint: Endpoint) -> Result<Remote> {
        let sftp = Sftp::open(handle, endpoint.route.clone()).await?;
        Ok(Remote { home: sftp.home.clone(), endpoint, backend: Backend::Sftp(Box::new(sftp)) })
    }

    /// Who is signed in: known once a folder was listed, on this connection or one before it to the
    /// same place, and never over FTP.
    pub fn identity(&self) -> Identity {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.identity.get().cloned().or_else(|| Some(known_identity(&sftp.route)?.1)).unwrap_or_default(),
            Backend::Ftp(_) => Identity::default(),
        }
    }

    /// An FTP Session's server. FTP doesn't say who the user is: what they may do comes from
    /// the listings, where the server says.
    pub(crate) fn ftp(ftp: Arc<ftp::Ftp>) -> Remote {
        let endpoint = ftp.endpoint();
        Remote { home: ftp.home.clone(), endpoint, backend: Backend::Ftp(ftp) }
    }

    pub async fn exists(&self, path: &str) -> Result<bool, OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.exists(path).await,
            Backend::Ftp(ftp) => ftp.exists(path).await,
        }
    }

    /// List a folder. Symlinks are followed to show what they point at.
    pub async fn list(&self, path: &str) -> Result<Listing, OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.list(path).await,
            Backend::Ftp(ftp) => ftp.list(path).await,
        }
    }

    pub async fn mkdir(&self, path: &str) -> Result<(), OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.mkdir(path).await,
            Backend::Ftp(ftp) => ftp.mkdir(path).await,
        }
    }

    /// Rename or move. Fails rather than replace an existing file.
    pub async fn rename(&self, from: &str, to: &str) -> Result<(), OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.rename(from, to, &Turns::default()).await,
            Backend::Ftp(ftp) => ftp.rename(from, to).await,
        }
    }

    /// Delete a file, or a folder with everything in it. Symlinks are removed, never followed.
    pub async fn remove(&self, path: &str) -> Result<(), OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.remove(path).await,
            Backend::Ftp(ftp) => ftp.remove(path).await,
        }
    }

    /// Move `from` to `to`, replacing what is at `to` once the move succeeded.
    pub async fn rename_replacing(&self, from: &str, to: &str) -> Result<(), OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.rename_replacing(from, to, &Turns::default()).await,
            Backend::Ftp(ftp) => ftp.rename_replacing(from, to).await,
        }
    }

    /// Copy a file or folder to `to` on the server, replacing what is there with `replace`.
    pub async fn copy(&self, from: &str, to: &str, replace: bool) -> Result<(), OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.copy(from, to, replace, &Turns::default()).await,
            Backend::Ftp(ftp) => ftp.copy(from, to, replace).await,
        }
    }

    /// Copy, move or delete `items` on the server: each path and, for a copy or move, where it
    /// goes. With `replace`, what is there already is replaced. Counts finished items in
    /// `progress` and puts their places in the list in `finished`.
    ///
    /// SFTP answers many requests in one round trip, so it works on several items at once (see
    /// [`Turns`]). One that fails, or a cancel, starts no more of them; those under way still finish:
    /// small files and at most one folder or large file.
    pub async fn run_on_server(
        &self, op: ServerOp, items: &[(String, Option<String>)], replace: bool, progress: &Progress, finished: &Mutex<HashSet<usize>>,
    ) -> Result<(), OpError> {
        progress.total.store(items.len() as u64, Ordering::Relaxed);
        let at_once = match (&self.backend, op) {
            (Backend::Sftp(_), _) if !independent(items) => 1,
            (Backend::Sftp(_), ServerOp::Copy) => PARALLEL,
            (Backend::Sftp(_), ServerOp::Move | ServerOp::Delete) => CHANGES,
            (Backend::Ftp(_), _) => 1,
        };
        let turns = &Turns { progress: Some(progress), ..Default::default() };
        let jobs = (0..items.len()).map(|i| async move {
            turns.check()?;
            self.run_item(op, &items[i], replace, turns).await.inspect_err(|_| turns.failed.store(true, Ordering::Release))?;
            finished.lock().unwrap_or_else(|e| e.into_inner()).insert(i);
            progress.add(1);
            Ok(())
        });
        all_started(jobs, at_once).await
    }

    async fn run_item(
        &self, op: ServerOp, (from, to): &(String, Option<String>), replace: bool, turns: &Turns<'_>,
    ) -> Result<(), OpError> {
        match (op, to, &self.backend) {
            (ServerOp::Delete, _, Backend::Sftp(sftp)) => sftp.remove_in_turn(from, turns).await,
            (ServerOp::Delete, _, Backend::Ftp(_)) => self.remove(from).await,
            (ServerOp::Copy, Some(to), Backend::Sftp(sftp)) => sftp.copy(from, to, replace, turns).await,
            (ServerOp::Copy, Some(to), Backend::Ftp(ftp)) => ftp.copy(from, to, replace).await,
            (ServerOp::Move, Some(to), Backend::Sftp(sftp)) if replace => sftp.rename_replacing(from, to, turns).await,
            (ServerOp::Move, Some(to), Backend::Sftp(sftp)) => sftp.rename(from, to, turns).await,
            (ServerOp::Move, Some(to), Backend::Ftp(ftp)) if replace => ftp.rename_replacing(from, to).await,
            (ServerOp::Move, Some(to), Backend::Ftp(ftp)) => ftp.rename(from, to).await,
            (_, None, _) => Ok(()),
        }
    }

    /// Whether the server's shell takes POSIX quotes as they are meant; false when it can't be
    /// asked. An FTP server has no shell.
    pub async fn has_posix_shell(&self) -> bool {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.is_posix_shell().await,
            Backend::Ftp(_) => false,
        }
    }

    /// Download a file or folder into `local_dir`. Returns where it was saved.
    pub async fn download(&self, remote_path: &str, local_dir: &Path, progress: &Progress) -> Result<PathBuf, OpError> {
        self.download_attempt(remote_path, local_dir, progress, &mut DownloadState::default()).await
    }

    /// Download using the previous attempt's partial file when it still matches the remote.
    /// Use one retry state for the lifetime of a Transfer, across connections and attempts.
    pub async fn download_with_retry(
        &self, remote_path: &str, local_dir: &Path, progress: &Progress, retry: &DownloadRetry,
    ) -> Result<PathBuf, OpError> {
        let mut state = retry.lock().await;
        if let Err(e) = progress.check() {
            state.discard().await;
            return Err(e);
        }
        self.download_attempt(remote_path, local_dir, progress, &mut state).await
    }

    async fn download_attempt(
        &self, remote_path: &str, local_dir: &Path, progress: &Progress, state: &mut DownloadState,
    ) -> Result<PathBuf, OpError> {
        progress.start_at(0);
        let result = match &self.backend {
            Backend::Sftp(sftp) => sftp.download_attempt(remote_path, local_dir, progress, state).await,
            Backend::Ftp(ftp) => ftp.download_attempt(remote_path, local_dir, progress, state).await,
        };
        state.after(&result, progress).await;
        result
    }

    /// Download a selection with bounded work in flight. One failed item leaves the rest running.
    pub fn download_many<'a>(
        &'a self,
        local_dir: &'a Path,
        requests: Vec<DownloadRequest>,
    ) -> impl futures::Stream<Item = (usize, Result<PathBuf, OpError>)> + 'a {
        let parallel = match &self.backend {
            // Leave room to look up metadata while all file slots are busy.
            Backend::Sftp(sftp) => sftp.parallel * 2,
            // A file can finish its local writes while its connection starts the next one.
            Backend::Ftp(_) => ftp::MAX_CONNECTIONS * 2,
        };
        futures::stream::once(async move {
            let files = self.list_download_selection(&requests).await;
            // Every request waits for its turn here rather than in the stream's buffer, so
            // one canceled behind thousands of others ends at once instead of on its turn.
            let turns = Arc::new(tokio::sync::Semaphore::new(parallel));
            futures::stream::iter(requests).map(move |request| {
                let info = files.get(file_name(&request.path)).copied();
                let turns = turns.clone();
                async move {
                    let turn = tokio::select! {
                        turn = turns.acquire_owned() => turn.ok(),
                        () = request.progress.cancelled() => None,
                    };
                    let result = match turn {
                        Some(_turn) => self.download_selected(&request, local_dir, info).await,
                        None => Err(OpError::canceled()),
                    };
                    (request.id, result)
                }
            }).buffer_unordered(usize::MAX)
        }).flatten()
    }

    async fn list_download_selection(&self, requests: &[DownloadRequest]) -> HashMap<String, DownloadMetadata> {
        // FTP returns a full listing in one data transfer, saving a command per sibling.
        // SFTP reads one batch per round trip, so keep its pipelined per-path checks.
        if !matches!(self.backend, Backend::Ftp(_)) {
            return HashMap::new();
        }
        let Some(dir) = requests.first().filter(|_| requests.len() >= 8).and_then(|request| parent(&request.path)) else {
            return HashMap::new();
        };
        let prefix = if dir == "/" { dir.clone() } else { format!("{dir}/") };
        if dir.starts_with('/')
            && requests.iter().all(|request| request.path.strip_prefix(&prefix).is_some_and(one_name))
            && requests.iter().any(|request| request.progress.check().is_ok())
            && let Ok(listing) = self.list(&dir).await
        {
            return listing.entries.into_iter().filter(|entry| entry.kind == Kind::File && !entry.link)
                .map(|entry| (entry.name, DownloadMetadata { size: entry.size, mode: entry.mode }))
                .collect();
        }
        HashMap::new()
    }

    async fn download_selected(
        &self,
        request: &DownloadRequest,
        local_dir: &Path,
        info: Option<DownloadMetadata>,
    ) -> Result<PathBuf, OpError> {
        let DownloadRequest { path, progress, retry, .. } = request;
        progress.waiting.store(0, Ordering::Relaxed);
        progress.check()?;
        match (&self.backend, info) {
            (Backend::Ftp(ftp), Some(info)) => ftp.download_listed_file(path, local_dir, progress, info).await,
            _ => self.download_with_retry(path, local_dir, progress, retry).await,
        }
    }

    /// Upload a local file or folder into `remote_dir` as `name`.
    pub async fn upload(&self, local: &Path, remote_dir: &str, name: &str, replace: bool, progress: &Progress) -> Result<String, OpError> {
        match &self.backend {
            Backend::Sftp(sftp) => sftp.upload(local, remote_dir, name, replace, progress).await,
            Backend::Ftp(ftp) => ftp.upload(local, remote_dir, name, replace, progress).await,
        }
    }

    /// Copy the file or folder `path` on this server into `remote_dir` on another server
    /// (`to`) as `name`, replacing what is there with `replace`. It goes through a private
    /// folder on this computer, removed afterwards: downloaded there, then uploaded, so it
    /// takes the same care as either (partial files, any mix of SFTP and FTP). Names and
    /// permissions this computer can't hold go around it (see [`Origin`]).
    /// `progress` counts both halves as one: half the bytes downloaded plus half uploaded.
    pub async fn copy_to(
        &self, path: &str, to: &Remote, remote_dir: &str, name: &str, replace: bool, progress: &Progress,
    ) -> Result<String, OpError> {
        let dir = std::env::temp_dir().join(format!("komando-copy-{}", crate::model::new_id()));
        // Only for this user: the files may be private.
        #[cfg(unix)]
        let created = tokio::fs::DirBuilder::new().mode(0o700).create(&dir).await;
        #[cfg(not(unix))]
        let created = tokio::fs::create_dir(&dir).await;
        created.map_err(|e| OpError::local(&e, &dir))?;
        let guard = TempDirGuard::new(dir);
        let result = async {
            let down = Progress::default();
            let show = |down: &Progress| (down.completed() / 2, down.total.load(Ordering::Relaxed));
            let (local, origin) = mirror(progress, &down, show, async {
                match &self.backend {
                    Backend::Sftp(sftp) => sftp.download_staged(path, guard.path(), &down).await,
                    Backend::Ftp(ftp) => ftp.download_staged(path, guard.path(), &down).await,
                }
            })
            .await?;
            let (half, size) = (down.completed() / 2, down.total.load(Ordering::Relaxed));
            let up = Progress::default();
            let show = |up: &Progress| (half + up.completed() / 2, size.max(up.total.load(Ordering::Relaxed)));
            mirror(progress, &up, show, async {
                match &to.backend {
                    Backend::Sftp(sftp) => sftp.upload_from(&local, remote_dir, name, replace, &up, Some(&origin)).await,
                    Backend::Ftp(ftp) => ftp.upload_from(&local, remote_dir, name, replace, &up, Some(&origin)).await,
                }
            })
            .await
        }
        .await;
        drop(guard);
        result
    }
}

/// Removes a temporary staging folder when dropped, even if the copy is canceled or panics.
pub(crate) struct TempDirGuard(PathBuf);

/// The folders of the copies under way, for [`discard_staged`].
static STAGED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Remove what copies under way have on this computer, as Komando quits: nothing else would, and it
/// is a server's files, whole and readable, in the temporary folder.
pub fn discard_staged() {
    remove_staged(&STAGED);
}

fn remove_staged(staged: &Mutex<Vec<PathBuf>>) {
    let staged = std::mem::take(&mut *staged.lock().unwrap_or_else(|e| e.into_inner()));
    for dir in staged {
        if let Err(err) = crate::model::ignore_not_found(std::fs::remove_dir_all(&dir)) {
            log::warn!("Could not remove {}: {err}", dir.display());
        }
    }
}

impl TempDirGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        STAGED.lock().unwrap_or_else(|e| e.into_inner()).push(path.clone());
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let dir = std::mem::take(&mut self.0);
        STAGED.lock().unwrap_or_else(|e| e.into_inner()).retain(|staged| *staged != dir);
        if crate::model::ignore_not_found(std::fs::remove_dir_all(&dir)).is_err() {
            // Something still has a file in it open. What is in it came from a server and mustn't
            // stay here, nor may waiting for that hold up this thread.
            std::thread::spawn(move || remove_local_folder(&dir));
        }
    }
}

/// Remove a folder of files that were only on their way, such as a download's that ended early. A
/// file another task was just creating when it ended, or one a virus scanner holds, can keep the
/// folder from going at first.
fn remove_local_folder(dir: &Path) {
    for tries in 0.. {
        match crate::model::ignore_not_found(std::fs::remove_dir_all(dir)) {
            Ok(()) => return,
            Err(_) if tries < 30 => std::thread::sleep(Duration::from_millis(100)),
            Err(err) => return log::warn!("Could not remove {}: {err}", dir.display()),
        }
    }
}

/// Remove what a folder download that failed or was canceled has written.
async fn discard_partial_folder(partial: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || remove_local_folder(&partial)).await;
}

/// Run `work`, which reports to `inner`, showing its progress on `outer` as `show` turns it
/// into bytes done and total. Canceling `outer` cancels `inner`.
async fn mirror<T>(
    outer: &Progress, inner: &Progress, show: impl Fn(&Progress) -> (u64, u64), work: impl Future<Output = T>,
) -> T {
    let sync = || {
        let (done, total) = show(inner);
        outer.total.store(total, Ordering::Relaxed);
        outer.done.store(done, Ordering::Relaxed);
        outer.waiting.store(inner.waiting.load(Ordering::Relaxed), Ordering::Relaxed);
    };
    futures::pin_mut!(work);
    let mut canceled = false;
    loop {
        tokio::select! {
            out = &mut work => {
                sync();
                return out;
            }
            () = outer.cancelled(), if !canceled => {
                canceled = true;
                inner.cancel();
            }
            () = tokio::time::sleep(Duration::from_millis(100)) => sync(),
        }
    }
}

/// How long what `id` said of a user is taken as still so. Groups rarely change, and a user who just
/// got one isn't kept out of its files for longer.
const IDENTITY_KEPT: Duration = Duration::from_secs(60 * 60);

/// What `id` said on each server, and when, by [`Endpoint::route`]: commands on a server may be
/// recorded there, so Komando asks once rather than with every connection.
static IDENTITIES: Mutex<BTreeMap<String, (Instant, Identity)>> = Mutex::new(BTreeMap::new());

fn known_identity(route: &str) -> Option<(Instant, Identity)> {
    IDENTITIES.lock().unwrap_or_else(|e| e.into_inner()).get(route).cloned()
}

/// An SFTP channel on a Session's connection, plus who is signed in.
pub struct Sftp {
    /// Browsing and file operations, and transfers where a second channel is refused.
    sftp: PacedChannel,
    handle: Arc<Handle<Client>>,
    /// Where the connection signed in ([`Endpoint::route`]).
    route: String,
    /// Who is signed in, from the first folder listed on (see [`Self::who`]).
    identity: tokio::sync::OnceCell<Identity>,
    /// The folder SFTP starts in (the user's home).
    pub home: String,
    /// What the server says it allows.
    limits: Option<Limits>,
    /// How many files transfers have open together (see [`files_at_once`]).
    parallel: usize,
    /// Remote paths an upload on this connection is writing to right now.
    uploading: Mutex<HashSet<String>>,
    /// What the transfers on this connection may have in flight together (KiB permits).
    budget: tokio::sync::Semaphore,
    /// Files the transfers on this connection may have open together.
    slots: tokio::sync::Semaphore,
    /// Opened by the first transfer. Cache a refusal so later transfers use `sftp` directly.
    paced: Arc<tokio::sync::OnceCell<Option<PacedChannel>>>,
    /// Whether the remote SSH exec shell quotes single-quoted arguments with POSIX/fish rules.
    /// Probed lazily once so `cp`/`mv`/`rm` never run with POSIX quoting on Windows `cmd.exe`,
    /// PowerShell, or `csh`/`tcsh`.
    posix_shell: tokio::sync::OnceCell<bool>,
    /// Small files the server's shell may copy next to other copies on this connection.
    small_copies: tokio::sync::Semaphore,
    /// Files and empty folders the server is removing (see [`DELETES`]).
    deletes: tokio::sync::Semaphore,
}

/// An SFTP channel, whose transfers' reads and writes are paced by [`flow::Flow`]. A connection has
/// one for browsing and a second one for transfers.
struct PacedChannel {
    raw: Arc<RawSftpSession>,
    receive_activity: Arc<ReceiveActivity>,
    /// Downloads and uploads are paced apart: a link is often faster one way than the other,
    /// and each queues in its own direction.
    down: Arc<flow::Flow>,
    up: Arc<flow::Flow>,
    /// The largest read and write the server takes.
    max_read: u32,
    max_write: u32,
}

impl PacedChannel {
    /// A second channel, to a server whose `limits` the first one asked for.
    async fn open(handle: &Handle<Client>, limits: Option<Limits>) -> Result<PacedChannel> {
        let channel = handle.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        // A queued download read must survive while earlier replies are still coming in.
        // Downloads use the channel's receive-idle deadline. Other operations below have
        // their own deadlines.
        Ok(Self::start(channel.into_stream(), u32::MAX.into(), limits, false).await?.0)
    }

    /// Start SFTP on `stream`. Each request may take `request_timeout_secs`. Asks for the server's
    /// limits unless they are known, and with `home` for the folder SFTP starts in, in the same round
    /// trip.
    async fn start<S>(
        stream: S, request_timeout_secs: u64, limits: Option<Limits>, home: bool,
    ) -> Result<(PacedChannel, Option<Limits>, Option<String>)>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let config = russh_sftp::client::Config { request_timeout_secs, ..Default::default() };
        let (stream, receive_activity) = Watched::new(stream);
        let mut raw = RawSftpSession::new_with_config(stream, config);
        let version = raw.init().await?;
        let (mut max_read, mut max_write) = (flow::MAX_REQUEST, flow::MAX_REQUEST);
        let says = version.extensions.get(russh_sftp::extensions::LIMITS).is_some_and(|v| v == "1");
        let limits = async {
            match limits {
                None if says => raw.limits().await.map(|limits| Some(Limits::from(limits))),
                known => Ok(known),
            }
        };
        let home = async {
            let name = if home { raw.realpath(".").await.ok() } else { None };
            name.and_then(|name| name.files.into_iter().next()).map(|file| file.filename)
        };
        let (limits, home) = tokio::join!(limits, home);
        let limits = limits?;
        if let Some(limits) = limits {
            let within = |limit: Option<u64>, len: u32| limit.filter(|&l| l > 0).map_or(len, |l| len.min(l.min(u32::MAX as u64) as u32));
            max_read = within(limits.read_len, max_read);
            max_write = within(limits.write_len, max_write);
            raw.set_limits(limits);
        }
        let channel = PacedChannel { raw: Arc::new(raw), receive_activity, down: Arc::default(), up: Arc::default(), max_read, max_write };
        Ok((channel, limits, home))
    }

    /// Open a remote file on this channel.
    async fn open_file(&self, path: &str, flags: OpenFlags) -> Result<RemoteHandle, OpError> {
        let (raw, at) = (self.raw.clone(), path.to_string());
        let open = async move { raw.open(at, flags, FileAttributes::empty()).await };
        self.opened(open).await.map_err(|e| OpError::from(e).at(path))
    }

    /// The handle `request` opens. A caller that stops waiting (a canceled folder, a listing ahead
    /// the user went past) leaves the answer to a task, which closes what the server opened for it
    /// after all. Otherwise it would stay open there until the channel ends, and after enough of
    /// them the server opens nothing more.
    async fn opened(
        &self, request: impl Future<Output = Result<russh_sftp::protocol::Handle, SftpError>> + Send + 'static,
    ) -> Result<RemoteHandle, SftpError> {
        let raw = self.raw.clone();
        let mut open = Box::pin(async move { Ok(RemoteHandle { raw, name: timed_request(request).await?.handle }) });
        // Sent now: what is asked for after this comes after it.
        match futures::poll!(open.as_mut()) {
            std::task::Poll::Ready(opened) => opened,
            std::task::Poll::Pending => tokio::spawn(open).await.unwrap_or_else(|_| Err(SftpError::UnexpectedBehavior("session closed".into()))),
        }
    }

    async fn canonicalize(&self, path: &str) -> Result<String, SftpError> {
        let name = self.raw.realpath(path).await?;
        name.files.into_iter().next().map(|file| file.filename).ok_or_else(|| SftpError::UnexpectedBehavior("no file".into()))
    }

    /// The attributes of what is at `path`, following a symlink.
    async fn metadata(&self, path: &str) -> Result<FileAttributes, SftpError> {
        self.raw.stat(path).await.map(|reply| reply.attrs)
    }

    async fn symlink_metadata(&self, path: &str) -> Result<FileAttributes, SftpError> {
        self.raw.lstat(path).await.map(|reply| reply.attrs)
    }

    async fn set_metadata(&self, path: &str, attrs: FileAttributes) -> Result<(), SftpError> {
        self.raw.setstat(path, attrs).await.map(drop)
    }

    async fn create_dir(&self, path: &str) -> Result<(), SftpError> {
        self.raw.mkdir(path, FileAttributes::empty()).await.map(drop)
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), SftpError> {
        self.raw.rename(from, to).await.map(drop)
    }

    async fn remove_file(&self, path: &str) -> Result<(), SftpError> {
        self.raw.remove(path).await.map(drop)
    }

    async fn remove_dir(&self, path: &str) -> Result<(), SftpError> {
        self.raw.rmdir(path).await.map(drop)
    }

    /// Everything in the folder `path`, by name and attributes, without `.` and `..`.
    ///
    /// A server sends a folder a batch at a time (OpenSSH: 100 items), so the batches are asked for
    /// several at once rather than a round trip each: two at first, as nearly every folder needs
    /// the second to say that it ends, then more for as long as there is more.
    async fn read_dir(&self, path: &str) -> Result<Vec<(String, FileAttributes)>, SftpError> {
        let (raw, at) = (self.raw.clone(), path.to_string());
        let handle = self.opened(async move { raw.opendir(at).await }).await?;
        let mut entries = vec![];
        let mut replies = VecDeque::new();
        let (mut at_once, mut largest, mut ended) = (2, 1, false);
        loop {
            while !ended && replies.len() < at_once.min((MAX_LISTING_AHEAD / largest).max(2)) {
                let mut reply = Box::pin(futures::future::maybe_done(self.raw.readdir(handle.name.clone())));
                // Sent now, so the replies are taken in the order the server read the folder.
                let _ = futures::poll!(reply.as_mut());
                replies.push_back(reply);
            }
            let Some(mut reply) = replies.pop_front() else { break };
            reply.as_mut().await;
            match reply.as_mut().take_output().expect("done, and taken once") {
                Ok(batch) => {
                    largest = largest.max(batch.files.iter().map(|file| file.filename.len() + file.longname.len() + 40).sum());
                    entries.extend(batch.files.into_iter().filter(|file| one_name(&file.filename)).map(|file| (file.filename, file.attrs)));
                    at_once = (at_once * 2).min(MAX_LISTINGS_AT_ONCE);
                }
                Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => ended = true,
                // Asked for past the end, which some servers call an error rather than the end.
                Err(_) if ended => {}
                Err(err) => return Err(err),
            }
        }
        handle.close_soon().await;
        Ok(entries)
    }
}

/// The most batches of a folder's listing asked for at once, and roughly the bytes they may take
/// together: a server with large batches gets fewer, so none waits long behind the others.
const MAX_LISTINGS_AT_ONCE: usize = 16;
const MAX_LISTING_AHEAD: usize = 1024 * 1024;

async fn timed_request<T>(request: impl Future<Output = Result<T, SftpError>>) -> Result<T, SftpError> {
    tokio::time::timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), request).await.unwrap_or(Err(SftpError::Timeout))
}

/// The attributes that set only the permission bits, with the file type left out.
fn mode_attrs(mode: u32) -> FileAttributes {
    let mut attrs = FileAttributes::empty();
    attrs.permissions = Some(mode & 0o7777);
    attrs
}

/// A file or folder open on a [`PacedChannel`], closed when dropped if not before.
struct RemoteHandle {
    raw: Arc<RawSftpSession>,
    /// The server's handle: opaque bytes, empty once closed.
    name: russh_sftp::protocol::SftpHandle,
}

impl RemoteHandle {
    /// Give the file the permission bits `mode`, if any, close it, and wait for the server to
    /// confirm: an upload is complete only then. Returns whether it has the mode.
    async fn close(mut self, mode: Option<u32>) -> Result<bool, SftpError> {
        // Taken as the close goes out, with nothing awaited in between: a handle closed twice
        // could be another file's by then.
        let name = std::mem::take(&mut self.name);
        let set_mode = async {
            let Some(mode) = mode else { return false };
            timed_request(self.raw.fsetstat(name.clone(), mode_attrs(mode))).await.is_ok()
        };
        // Both sent at once, in this order: `join` polls its first future first.
        let (has_mode, closed) = futures::future::join(set_mode, timed_request(self.raw.close(name.clone()))).await;
        closed.map(|_| has_mode)
    }

    /// Close it without waiting for the server to confirm. What is asked for after this comes after
    /// the close.
    async fn close_soon(mut self) {
        let (raw, name) = (self.raw.clone(), std::mem::take(&mut self.name));
        let mut close = Box::pin(async move { drop(timed_request(raw.close(name)).await) });
        if futures::poll!(close.as_mut()).is_pending() {
            tokio::spawn(close);
        }
    }
}

impl Drop for RemoteHandle {
    fn drop(&mut self) {
        if !self.name.as_bytes().is_empty()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let (raw, name) = (self.raw.clone(), std::mem::take(&mut self.name));
            runtime.spawn(async move {
                let _ = timed_request(raw.close(name)).await;
            });
        }
    }
}

/// A remote file opened for a download.
struct PacedFile<'a> {
    channel: &'a PacedChannel,
    handle: RemoteHandle,
    /// The size the file had when listed; reading goes on past it if it has grown.
    size: Option<u64>,
}

struct ReadReply(tokio::task::JoinHandle<Result<Vec<u8>, SftpError>>);

impl Drop for ReadReply {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl PacedFile<'_> {
    /// Check the end of the previous attempt before appending to it. Its reads are watched like
    /// the download's: the paced channel has no request deadline of its own.
    async fn matches_overlap(&self, start: u64, expected: &[u8], remote: &str, progress: &Progress) -> Result<bool, OpError> {
        let mut checked = 0;
        while checked < expected.len() {
            let len = ((expected.len() - checked) as u32).min(self.channel.max_read);
            let read = self.channel.raw.read(&self.handle.name, start + checked as u64, len);
            let reply = download_watch::read(progress, Some(&self.channel.receive_activity), read).await?;
            match reply {
                Ok(reply) if !reply.data.is_empty() && expected[checked..].starts_with(&reply.data) => {
                    checked += reply.data.len();
                }
                Ok(_) => return Ok(false),
                Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => return Ok(false),
                Err(e) => return Err(OpError::from(e).at(remote)),
            }
        }
        Ok(true)
    }

    /// Copy all of it to `output`, another file on the same channel: several parts at once, each
    /// read and then written. `from` and `to` are the paths to name in an error.
    async fn copy_to_remote(&self, output: &RemoteHandle, from: &str, to: &str, progress: &Progress) -> Result<(), OpError> {
        let (channel, size) = (self.channel, self.size.unwrap_or(0));
        let chunk = channel.max_read.min(channel.max_write);
        // As many parts may be on their way here as back to the server.
        let (reads, writes) = (&tokio::sync::Semaphore::new(PIPELINE), &tokio::sync::Semaphore::new(PIPELINE));
        // Copies the part at `offset`. Its length is less than `chunk` where the file ends.
        let copy = |offset: u64| {
            let input = &self.handle;
            async move {
                let reading = reads.acquire().await.expect("never closed");
                progress.check()?;
                let mut data = vec![];
                while data.len() < chunk as usize {
                    let read = channel.raw.read(&input.name, offset + data.len() as u64, chunk - data.len() as u32);
                    match timed_request(read).await {
                        Ok(more) if more.data.is_empty() => break,
                        Ok(more) if data.is_empty() => data = more.data,
                        Ok(more) => data.extend_from_slice(&more.data),
                        Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
                        Err(err) => return Err(OpError::from(err).at(from)),
                    }
                    // Less than asked for, as the file ends where the listing said.
                    if offset + data.len() as u64 == size {
                        break;
                    }
                }
                drop(reading);
                let len = data.len();
                if len > 0 {
                    let _writing = writes.acquire().await.expect("never closed");
                    let write = channel.raw.write(output.name.clone(), offset, data);
                    timed_request(write).await.map_err(|e| OpError::from(e).at(to))?;
                }
                Ok::<_, OpError>(len as u64)
            }
        };
        let chunk = chunk as u64;
        // Up to the listed size several parts at once, until one ends the file.
        let ended = AtomicBool::new(false);
        let offsets = (0..=size / chunk).map(|part| part * chunk).take_while(|_| !ended.load(Ordering::Relaxed));
        let mut parts = std::pin::pin!(futures::stream::iter(offsets.map(copy)).buffered(2 * PIPELINE));
        let (mut end, mut more) = (0, true);
        while let Some(len) = parts.try_next().await? {
            if !ended.load(Ordering::Relaxed) {
                end += len;
                more = len == chunk;
                ended.store(!more, Ordering::Relaxed);
            } else if len > 0 {
                // It has grown since a part ended it: that part needs what came after it.
                more = true;
            }
        }
        // From there on, if it has grown, in turn.
        while more {
            let len = copy(end).await?;
            end += len;
            more = len == chunk;
        }
        Ok(())
    }

    /// Read `len` bytes at `offset`, on a task of its own so its round trip is timed as it
    /// happens, not when the download loop gets to it.
    fn read(&self, offset: u64, len: u32) -> ReadReply {
        let (raw, flow, name) = (self.channel.raw.clone(), self.channel.down.clone(), self.handle.name.clone());
        // Dropping a stalled or canceled download releases even the reads that never ran.
        let reservation = Reserved { flow, len };
        ReadReply(tokio::spawn(async move {
            let sent = Instant::now();
            let reply = raw.read(name, offset, len).await;
            reservation.finish(reply.is_ok().then(|| sent.elapsed()));
            reply.map(|data| data.data)
        }))
    }

    async fn copy_to(&self, start: u64, output: &mut tokio::fs::File, remote: &str, local: &Path, progress: &Progress) -> Result<(), OpError> {
        let mut writer = tokio::io::BufWriter::with_capacity(transfer_buf_len(self.size, WRITE_BUF), output);
        let result = self.copy_to_writer(start, &mut writer, remote, local, progress).await;
        // Flush buffered bytes before returning so a partial checkpoint never records bytes that
        // have not reached the OS file. Canceled transfers discard their partial anyway.
        if !matches!(&result, Err(e) if e.kind == ErrorKind::Canceled) {
            writer.flush().await.map_err(|e| OpError::local(&e, local))?;
        }
        result
    }

    async fn copy_to_writer(
        &self, start: u64, output: &mut (impl tokio::io::AsyncWrite + Unpin), remote: &str, local: &Path, progress: &Progress,
    ) -> Result<(), OpError> {
        let flow = &self.channel.down;
        let activity = Some(self.channel.receive_activity.as_ref());
        let mut idle = download_watch::Idle::new();
        // Reads on their way, oldest first: where each starts, how long, and its reply.
        let mut pending: std::collections::VecDeque<(u64, u32, ReadReply)> = Default::default();
        // Where the next read starts.
        let mut next = start;
        // Reads stop at the listed size, plus one read past it that finds the end (or more, if
        // the file has grown), asked for along with the others rather than after them.
        let mut limit = self.size;
        let at_most = |next: u64, limit: Option<u64>| match limit {
            Some(limit) if next < limit => (limit - next).min(self.channel.max_read as u64) as u32,
            // A one-byte EOF probe leaves room for other small files in the window. If the
            // file grew, the loop sees that byte and continues reading past the listed size.
            Some(limit) if next == limit && limit <= 16 * 1024 => 1,
            _ => self.channel.max_read,
        };
        loop {
            progress.check()?;
            // Pacing gives back room as replies arrive. A delayed reply can still hold up
            // writes, so keep at most two full network windows plus one request ahead of disk:
            // one window would stop a link whose pacing has reached it (8 MiB in flight)
            // whenever the oldest reply is merely late, rather than held up.
            let first_unwritten = pending.front().map_or(next, |(offset, _, _)| *offset);
            let can_read = |next| {
                next - first_unwritten <= 2 * flow::MAX_WINDOW && limit.is_none_or(|limit| next <= limit)
            };
            // Listen before reserving so a reply arriving in between can make room.
            let room = flow.room();
            while can_read(next)
                && let Some(len) = flow.try_reserve(at_most(next, limit))
            {
                pending.push_back((next, len, self.read(next, len)));
                next += len as u64;
            }
            if pending.is_empty() {
                // The read past the listed size brought more: the file has grown.
                if limit.is_some_and(|limit| next > limit) {
                    limit = None;
                } else {
                    // Other transfers have the room: wait for some.
                    let len = tokio::select! {
                        biased;
                        () = progress.cancelled() => return Err(OpError::canceled()),
                        len = flow.reserve(at_most(next, limit)) => len,
                    };
                    pending.push_back((next, len, self.read(next, len)));
                    idle = download_watch::Idle::new();
                    next += len as u64;
                }
                continue;
            }
            let reply = tokio::select! {
                biased;
                () = progress.cancelled() => return Err(OpError::canceled()),
                reply = &mut pending.front_mut().expect("not empty").2.0 => reply,
                stalled = idle.wait(activity) => return Err(stalled),
                // Room for more reads.
                _ = room, if can_read(next) => continue,
            };
            let (offset, len, _) = pending.pop_front().expect("not empty");
            let mut reply = reply.map_err(|_| OpError::connection())?;
            let (mut at, end) = (offset, offset + len as u64);
            loop {
                match reply {
                    Ok(data) if data.is_empty() => return Ok(()),
                    Ok(data) => {
                        output.write_all(&data).await.map_err(|e| OpError::local(&e, local))?;
                        progress.add(data.len() as u64);
                        at += data.len() as u64;
                    }
                    Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => return Ok(()),
                    Err(e) => return Err(OpError::from(e).at(remote)),
                }
                if at >= end {
                    break;
                }
                // Less than asked for before the end: get the rest before anything after it.
                let rest = self.channel.raw.read(&self.handle.name, at, (end - at) as u32);
                reply = download_watch::read(progress, activity, rest).await?.map(|more| more.data);
            }
            idle = download_watch::Idle::new();
        }
    }
}

/// A remote file created for an upload.
struct PacedUpload<'a> {
    channel: &'a PacedChannel,
    handle: RemoteHandle,
}

struct WriteReply<T = ()>(tokio::task::JoinHandle<Result<T, SftpError>>);

impl<T> Drop for WriteReply<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl PacedUpload<'_> {
    /// Write all of `input`, `size` bytes when last looked at, to the file, give it the
    /// permission bits `mode`, if any, and close it, waiting for the server to confirm it all.
    /// Returns whether the file has the mode.
    async fn send(
        self, input: &mut tokio::fs::File, size: u64, mode: Option<u32>, local: &Path, remote: &str, progress: &Progress,
    ) -> Result<bool, OpError> {
        if let Some(data) = self.read_whole(input, size, local, progress).await? {
            return self.write_whole(data, mode, remote, progress).await;
        }
        self.copy_from(input, local, remote, progress).await?;
        self.handle.close(mode).await.map_err(|e| OpError::from(e).at(remote))
    }

    /// All of `input` if it fits one write, with room for it reserved. `None`: it doesn't, and
    /// nothing was read.
    async fn read_whole(
        &self, input: &mut tokio::fs::File, size: u64, local: &Path, progress: &Progress,
    ) -> Result<Option<(Vec<u8>, Reserved<Arc<flow::Flow>>)>, OpError> {
        if size >= self.channel.max_write as u64 {
            return Ok(None);
        }
        let flow = self.channel.up.clone();
        // One byte more, to see the end of the file.
        let len = tokio::select! {
            biased;
            () = progress.cancelled() => return Err(OpError::canceled()),
            len = flow.reserve(size as u32 + 1) => len,
        };
        let mut room = Reserved { flow, len };
        if len as u64 <= size {
            return Ok(None);
        }
        let data = read_up_to(input, len as usize).await.map_err(|e| OpError::local(&e, local))?;
        if data.len() == len as usize {
            // It has grown.
            input.rewind().await.map_err(|e| OpError::local(&e, local))?;
            return Ok(None);
        }
        room.give_back(len - data.len() as u32);
        Ok(Some((data, room)))
    }

    /// Write `data`, all of the file, along with what comes after it: its permission bits and
    /// closing it. A server carries out requests on one file in the order they come (SFTP draft
    /// 02, section 6.1), and the answer to each is still checked. So a small file takes one
    /// round trip once it is open, where waiting for each answer in turn took up to three.
    async fn write_whole(
        self, (data, room): (Vec<u8>, Reserved<Arc<flow::Flow>>), mode: Option<u32>, remote: &str, progress: &Progress,
    ) -> Result<bool, OpError> {
        let len = data.len() as u64;
        let (raw, handle) = (self.channel.raw.clone(), self.handle);
        // On a task of its own, as in `write`.
        let mut reply = WriteReply(tokio::spawn(async move {
            let name = handle.name.clone();
            let write = async {
                if data.is_empty() {
                    return Ok(());
                }
                let sent = Instant::now();
                let reply = timed_request(raw.write(name, 0, data)).await;
                room.finish(reply.is_ok().then(|| sent.elapsed()));
                reply.map(drop)
            };
            // Sent in this order: `join` polls its first future first.
            let (written, closed) = futures::future::join(write, handle.close(mode)).await;
            written.and(closed)
        }));
        let reply = tokio::select! {
            biased;
            () = progress.cancelled() => return Err(OpError::canceled()),
            reply = &mut reply.0 => reply,
        };
        let has_mode = reply.map_err(|_| OpError::connection())?.map_err(|e| OpError::from(e).at(remote))?;
        progress.add(len);
        Ok(has_mode)
    }

    /// Write `data` at `offset`, on a task of its own so its round trip is timed as it
    /// happens, not when the upload loop gets to it.
    fn write(&self, offset: u64, data: Vec<u8>) -> WriteReply {
        let (raw, flow, name) = (self.channel.raw.clone(), self.channel.up.clone(), self.handle.name.clone());
        let len = data.len() as u32;
        // Dropping a canceled or failed upload releases even the writes that never ran.
        let reservation = Reserved { flow, len };
        WriteReply(tokio::spawn(async move {
            let sent = Instant::now();
            let reply = timed_request(raw.write(name, offset, data)).await;
            reservation.finish(reply.is_ok().then(|| sent.elapsed()));
            reply.map(drop)
        }))
    }

    async fn copy_from(&self, input: &mut tokio::fs::File, local: &Path, remote: &str, progress: &Progress) -> Result<(), OpError> {
        let flow = &self.channel.up;
        // Writes on their way, oldest first: how long each is, and its reply.
        let mut pending: std::collections::VecDeque<(u32, WriteReply)> = Default::default();
        let mut offset = 0u64;
        let mut read_all = false;
        loop {
            progress.check()?;
            // Listen before reserving so a reply arriving in between can make room.
            let room = flow.room();
            while !read_all {
                let len = match flow.try_reserve(self.channel.max_write) {
                    Some(len) => len,
                    // Other transfers have the room: wait for some.
                    None if pending.is_empty() => tokio::select! {
                        biased;
                        () = progress.cancelled() => return Err(OpError::canceled()),
                        len = flow.reserve(self.channel.max_write) => len,
                    },
                    None => break,
                };
                // Given back unless a write takes it: also when this upload is dropped while
                // reading (another file of the folder failed), or later uploads would wait.
                let mut reserved = Reserved { flow: flow.as_ref(), len };
                let data = read_up_to(input, len as usize).await.map_err(|e| OpError::local(&e, local))?;
                // Room taken but not used (the end of the file) goes back; the rest is the write's.
                reserved.len -= data.len() as u32;
                drop(reserved);
                if data.is_empty() {
                    read_all = true;
                    break;
                }
                let n = data.len() as u32;
                pending.push_back((n, self.write(offset, data)));
                offset += n as u64;
            }
            let Some((_, front)) = pending.front_mut() else { return Ok(()) };
            let reply = tokio::select! {
                biased;
                () = progress.cancelled() => return Err(OpError::canceled()),
                reply = &mut front.0 => reply,
                // Room for more writes.
                _ = room, if !read_all => continue,
            };
            let (len, _) = pending.pop_front().expect("not empty");
            reply.map_err(|_| OpError::connection())?.map_err(|e| OpError::from(e).at(remote))?;
            progress.add(len as u64);
        }
    }
}

/// Room in a [`flow::Flow`] reserved for a write, given back when dropped.
struct Reserved<F: std::borrow::Borrow<flow::Flow>> {
    flow: F,
    len: u32,
}

impl<F: std::borrow::Borrow<flow::Flow>> Reserved<F> {
    fn finish(mut self, rtt: Option<Duration>) {
        self.flow.borrow().done(std::mem::take(&mut self.len), rtt);
    }

    /// Give back `unused` of it now.
    fn give_back(&mut self, unused: u32) {
        self.len -= unused;
        self.flow.borrow().done(unused, None);
    }
}

impl<F: std::borrow::Borrow<flow::Flow>> Drop for Reserved<F> {
    fn drop(&mut self) {
        if self.len > 0 {
            self.flow.borrow().done(self.len, None);
        }
    }
}

/// Read from `input` until `len` bytes or its end, without zero-initializing the buffer first.
async fn read_up_to(input: &mut tokio::fs::File, len: usize) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::with_capacity(len);
    let mut limited = input.take(len as u64);
    while limited.limit() > 0 {
        let n = limited.read_buf(&mut data).await?;
        if n == 0 {
            break;
        }
    }
    Ok(data)
}

/// A file's turn among the connection's transfers, until dropped.
struct Room<'a> {
    _slot: tokio::sync::SemaphorePermit<'a>,
    _budget: tokio::sync::SemaphorePermit<'a>,
}

/// Whose turn it is among the items of one job (a copy, move or delete of some items). Small files
/// go side by side. A folder or large file takes long, so those go one at a time: a cancel or an
/// error then stops the job before the next one, as [`Turns::check`] is asked again once it is due.
struct Turns<'a> {
    large: tokio::sync::Semaphore,
    /// Commands the server's shell runs: up to [`SHELL_COPIES`] small files, anything else alone.
    shell: tokio::sync::Semaphore,
    /// The job's, whose cancel ends it.
    progress: Option<&'a Progress>,
    /// An item failed.
    failed: AtomicBool,
}

impl Default for Turns<'_> {
    fn default() -> Self {
        Self {
            large: tokio::sync::Semaphore::new(1),
            shell: tokio::sync::Semaphore::new(SHELL_COPIES as usize),
            progress: None,
            failed: AtomicBool::new(false),
        }
    }
}

impl Turns<'_> {
    /// Whether the job still goes on.
    fn check(&self) -> Result<(), OpError> {
        if self.failed.load(Ordering::Acquire) {
            return Err(OpError::canceled());
        }
        self.progress.map_or(Ok(()), Progress::check)
    }

    async fn large(&self) -> Result<tokio::sync::SemaphorePermit<'_>, OpError> {
        let turn = self.large.acquire().await.expect("never closed");
        self.check().map(|()| turn)
    }

    /// The shell's turn, next to up to [`SHELL_COPIES`] others or `alone`.
    async fn shell(&self, alone: bool) -> Result<tokio::sync::SemaphorePermit<'_>, OpError> {
        let turn = self.shell.acquire_many(if alone { SHELL_COPIES } else { 1 }).await.expect("never closed");
        self.check().map(|()| turn)
    }
}

/// A remote path claimed by one upload until dropped, so a second upload to the same place
/// can't take over (and delete) the first one's partial file.
struct UploadClaim<'a> {
    set: &'a Mutex<HashSet<String>>,
    path: String,
}

impl Drop for UploadClaim<'_> {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.path);
    }
}

/// Add `data` to a command's output, up to a limit: the commands Komando runs print a line or an
/// error each, and one that never stops printing must not fill the memory.
fn keep_output(output: &mut Vec<u8>, data: &[u8]) {
    const LIMIT: usize = 1024 * 1024;
    output.extend_from_slice(&data[..data.len().min(LIMIT.saturating_sub(output.len()))]);
}

pub struct ExecOutput {
    pub code: Option<u32>,
    pub stdout: String,
    pub stderr: String,
}

impl Sftp {
    pub(crate) async fn open(handle: Arc<Handle<Client>>, route: String) -> Result<Sftp> {
        let channel = tokio::time::timeout(OPEN_TIMEOUT, handle.channel_open_session())
            .await
            .map_err(|_| anyhow!("The server did not open a channel for SFTP in time."))?
            .map_err(|e| anyhow!("Couldn't open a channel: {e}"))?;
        channel.request_subsystem(true, "sftp").await.map_err(|e| anyhow!("Couldn't start SFTP: {e}"))?;
        let start = PacedChannel::start(channel.into_stream(), REQUEST_TIMEOUT_SECS, None, true);
        let (sftp, limits, home) = tokio::time::timeout(OPEN_TIMEOUT, start)
            .await
            .map_err(|_| anyhow!("The server did not start SFTP. It may not offer it."))?
            .map_err(|e| anyhow!("Couldn't start SFTP: {e}"))?;
        let parallel = files_at_once(limits.and_then(|limits| limits.open_handles));
        Ok(Sftp {
            sftp,
            handle,
            route,
            identity: Default::default(),
            home: home.unwrap_or_else(|| "/".into()),
            limits,
            parallel,
            uploading: Mutex::default(),
            budget: tokio::sync::Semaphore::new(BUDGET_KIB as usize),
            slots: tokio::sync::Semaphore::new(parallel),
            paced: Arc::default(),
            posix_shell: tokio::sync::OnceCell::new(),
            small_copies: tokio::sync::Semaphore::new(SHELL_COPIES as usize),
            deletes: tokio::sync::Semaphore::new(DELETES),
        })
    }

    /// Who is signed in, from `id` on the server. It says what the user may do with what a folder
    /// shows, so it runs with the first one listed, not for a connection that only transfers, and
    /// not where it ran in the last while ([`IDENTITIES`]).
    async fn who(&self) -> &Identity {
        let ask = || async {
            if let Some((_, identity)) = known_identity(&self.route).filter(|(at, _)| at.elapsed() < IDENTITY_KEPT) {
                return identity;
            }
            let identity = match tokio::time::timeout(Duration::from_secs(10), self.exec("id")).await {
                Ok(Ok(out)) if out.code == Some(0) => Identity::parse_id(&out.stdout),
                // It runs no commands, or has no `id`, and needn't be asked each time.
                Ok(Ok(_)) => Identity::default(),
                Ok(Err(err)) if err.kind == ErrorKind::Unsupported => Identity::default(),
                // No answer, which says nothing about the next connection.
                _ => return Identity::default(),
            };
            let mut known = IDENTITIES.lock().unwrap_or_else(|e| e.into_inner());
            known.insert(self.route.clone(), (Instant::now(), identity.clone()));
            identity
        };
        self.identity.get_or_init(ask).await
    }

    /// Run a command on the server (for what SFTP can't do: copying).
    pub async fn exec(&self, command: &str) -> Result<ExecOutput, OpError> {
        Self::exec_on(&self.handle, command).await
    }

    /// Whether the remote exec shell handles POSIX/fish single-quoted arguments literally
    /// (without expanding `$HOME` or `!` history, and without leaving literal quotes as `cmd.exe` does)
    /// and `'\''` as a quote, which PowerShell reads otherwise even where it finds a `printf`.
    async fn is_posix_shell(&self) -> bool {
        *self
            .posix_shell
            .get_or_init(|| async {
                match tokio::time::timeout(OPEN_TIMEOUT, self.exec("printf '%s' 'a$HOME!b'\\''c'")).await {
                    Ok(Ok(out)) => out.code == Some(0) && out.stdout == "a$HOME!b'c",
                    _ => false,
                }
            })
            .await
    }

    /// Run a POSIX-quoted command only when the remote shell is verified POSIX/fish-compatible
    /// and none of the paths contain newlines or NULs.
    async fn exec_posix(&self, paths: &[&str], command: &str) -> Result<ExecOutput, OpError> {
        if paths.iter().any(|p| p.contains(['\r', '\n', '\0'])) || !self.is_posix_shell().await {
            return Err(OpError::new(ErrorKind::Unsupported, "The server doesn't run POSIX shell commands"));
        }
        self.exec(command).await
    }

    async fn exec_on(handle: &Handle<Client>, command: &str) -> Result<ExecOutput, OpError> {
        let mut channel = handle.channel_open_session().await.map_err(|err| match err {
            // A server that allows one session per connection (the SFTP one) refuses another:
            // no commands, but the connection is fine.
            russh::Error::ChannelOpenFailure(_) => OpError::new(ErrorKind::Unsupported, "The server doesn't allow running commands"),
            _ => OpError::connection(),
        })?;
        channel.exec(true, command).await.map_err(|_| OpError::connection())?;
        // Nothing is typed into it. An account forced into an SFTP server or a menu runs that
        // instead of the command, and would wait for input until the caller gave up.
        channel.eof().await.map_err(|_| OpError::connection())?;
        let (mut stdout, mut stderr, mut code) = (Vec::new(), Vec::new(), None);
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Data { data }) => keep_output(&mut stdout, &data),
                Some(ChannelMsg::ExtendedData { data, .. }) => keep_output(&mut stderr, &data),
                Some(ChannelMsg::ExitStatus { exit_status }) => code = Some(exit_status),
                Some(ChannelMsg::Failure) => {
                    return Err(OpError::new(ErrorKind::Unsupported, "The server doesn't allow running commands"));
                }
                Some(ChannelMsg::Close) | None => break,
                Some(_) => {}
            }
        }
        Ok(ExecOutput {
            code,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }

    pub async fn canonicalize(&self, path: &str) -> Result<String, OpError> {
        self.sftp.canonicalize(path).await.map_err(|e| OpError::from(e).at(path))
    }

    pub async fn exists(&self, path: &str) -> Result<bool, OpError> {
        match self.sftp.symlink_metadata(path).await {
            Ok(_) => Ok(true),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(false),
            Err(e) => Err(OpError::from(e).at(path)),
        }
    }

    /// The folder at `path` as the server names it, its attributes and what is in it.
    async fn read_folder(&self, path: &str) -> Result<(String, FileAttributes, Vec<(String, FileAttributes)>), OpError> {
        // For normalized absolute paths (every folder click, breadcrumb and Favorite),
        // pipeline REALPATH, STAT and OPENDIR together to save a full round trip on slow links.
        // STAT and OPENDIR follow symlinks, and REALPATH supplies the canonical path for the
        // listing and its entries. Let READDIR finish even if STAT fails so the library closes
        // its directory handle cleanly, then keep REALPATH -> STAT -> READDIR error precedence.
        let (path, attrs, read) = if is_clean_absolute(path) {
            let (canon, attrs, read) = tokio::join!(
                self.sftp.canonicalize(path),
                self.sftp.metadata(path),
                self.read_dir(path),
            );
            (canon.map_err(|e| OpError::from(e).at(path))?, attrs, read)
        } else {
            let path = self.canonicalize(path).await?;
            let (attrs, read) = tokio::join!(self.sftp.metadata(path.as_str()), self.read_dir(path.as_str()));
            (path, attrs, read)
        };
        let attrs = attrs.map_err(|e| OpError::from(e).at(&path))?;
        if !is_dir_mode(attrs.permissions) && attrs.permissions.is_some() {
            return Err(OpError::new(ErrorKind::Other, format!("Not a folder: {path}")));
        }
        Ok((path, attrs, read?))
    }

    /// List a folder. Symlinks are followed to show what they point at.
    pub async fn list(&self, path: &str) -> Result<Listing, OpError> {
        // Side by side, as neither needs the other: the first folder waits no round trip longer.
        let (folder, me) = tokio::join!(self.read_folder(path), self.who());
        let (path, attrs, raw) = folder?;
        let dir_access = access(me, attrs.permissions, attrs.uid, attrs.gid, true);
        // Look up only symlinks, a few at a time, avoiding path and future allocations for plain
        // files and folders.
        let links: Vec<(usize, String)> = raw
            .iter()
            .enumerate()
            .filter(|(_, (_, attrs))| is_link_mode(attrs.permissions))
            .map(|(i, (name, _))| (i, join(&path, name)))
            .collect();
        let entries = if links.is_empty() {
            raw.into_iter().map(|(name, attrs)| Entry::from_attrs(&path, name, &attrs, None, me)).collect()
        } else {
            let session = &self.sftp;
            let resolved: Vec<(usize, Option<FileAttributes>)> = futures::stream::iter(links)
                .map(|(i, full)| async move { (i, session.metadata(&full).await.ok()) })
                .buffered(LOOKUPS)
                .collect()
                .await;
            let mut targets: HashMap<usize, FileAttributes> =
                resolved.into_iter().filter_map(|(i, attrs)| attrs.map(|a| (i, a))).collect();
            raw.into_iter()
                .enumerate()
                .map(|(i, (name, attrs))| Entry::from_attrs(&path, name, &attrs, targets.remove(&i).as_ref(), me))
                .collect()
        };
        Ok(Listing { path, entries, access: dir_access })
    }

    pub async fn mkdir(&self, path: &str) -> Result<(), OpError> {
        if self.exists(path).await? {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{}\" already exists", file_name(path))));
        }
        self.sftp.create_dir(path).await.map_err(|e| OpError::from(e).at(path))
    }

    /// Whether what is found at `to` is `from` itself, on a server that ignores case.
    async fn is_own_name(&self, from: &str, to: &str) -> Result<bool, OpError> {
        let Some(dir) = differs_in_case(from, to) else { return Ok(false) };
        let listed = self.read_dir(&dir).await?;
        Ok(only_name(from, to, listed.iter().map(|(name, _)| name.as_str())))
    }

    /// Rename or move. Fails rather than replace an existing file.
    async fn rename(&self, from: &str, to: &str, turns: &Turns<'_>) -> Result<(), OpError> {
        if from == to {
            return Ok(());
        }
        if self.exists(to).await? && !self.is_own_name(from, to).await? {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{}\" already exists in {}", file_name(to), parent(to).unwrap_or_default())));
        }
        match self.sftp.rename(from, to).await {
            Ok(()) => Ok(()),
            Err(err) => {
                let err = OpError::from(err);
                // Across file systems the server can't rename; `mv` copies instead.
                if err.kind == ErrorKind::Other {
                    let _alone = turns.shell(true).await?;
                    let out = match self.exec_posix(&[from, to], &format!("mv -- {} {}", shell_quote(from), shell_quote(to))).await {
                        Ok(out) => out,
                        // No POSIX shell here: the rename's own error says more.
                        Err(exec) if exec.kind == ErrorKind::Unsupported => return Err(err.at(from)),
                        Err(exec) => return Err(exec),
                    };
                    if out.code == Some(0) {
                        return Ok(());
                    }
                    return Err(OpError::from_message(&out.stderr).at(from));
                }
                Err(err.at(from))
            }
        }
    }

    /// Delete a file, or a folder with everything in it. Symlinks are removed, never followed.
    pub async fn remove(&self, path: &str) -> Result<(), OpError> {
        self.remove_in_turn(path, &Turns::default()).await
    }

    async fn remove_in_turn(&self, path: &str, turns: &Turns<'_>) -> Result<(), OpError> {
        let attrs = self.sftp.symlink_metadata(path).await.map_err(|e| OpError::from(e).at(path))?;
        if !is_dir_mode(attrs.permissions) {
            return self.sftp.remove_file(path).await.map_err(|e| OpError::from(e).at(path));
        }
        let _turn = turns.large().await?;
        // A level of folders at a time: list them, delete their files as they are found. Then
        // the folders themselves, deepest level first.
        let mut levels = vec![vec![path.to_string()]];
        let mut plan = PlanSize::default();
        loop {
            let level = levels.last().expect("starts with one");
            let below: Vec<Vec<String>> = futures::stream::iter(level.clone())
                .map(|dir| async move {
                    let read = self.read_dir_in_turn(&dir).await?;
                    let (mut folders, mut files) = (vec![], vec![]);
                    for (name, attrs) in read {
                        let child = join(&dir, &name);
                        if is_dir_mode(attrs.permissions) { folders.push(child) } else { files.push(child) }
                    }
                    futures::stream::iter(files)
                        .map(|file| async move {
                            let _turn = self.deletes.acquire().await.expect("never closed");
                            self.sftp.remove_file(file.as_str()).await.map_err(|e| OpError::from(e).at(&file))
                        })
                        .buffer_unordered(DELETES)
                        .try_collect::<Vec<()>>()
                        .await?;
                    Ok::<_, OpError>(folders)
                })
                // Listed only [`PARALLEL`] at a time; the next ones don't wait for the deletes.
                .buffer_unordered(2 * PARALLEL)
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
            futures::stream::iter(level)
                .map(|dir| async move {
                    let _turn = self.deletes.acquire().await.expect("never closed");
                    self.sftp.remove_dir(dir.as_str()).await.map_err(|e| OpError::from(e).at(&dir))
                })
                .buffer_unordered(DELETES)
                .try_collect::<Vec<()>>()
                .await?;
        }
        Ok(())
    }

    /// Move `from` to `to`, replacing what is at `to`. The old one is moved aside, not deleted,
    /// until the new one is in its place: if that fails, it goes back and nothing is lost.
    async fn rename_replacing(&self, from: &str, to: &str, turns: &Turns<'_>) -> Result<(), OpError> {
        if from == to {
            return Ok(());
        }
        // Moving the old one aside would take `from` with it.
        if is_within(from, to) {
            return Err(OpError::new(ErrorKind::Other, format!("\"{}\" is inside the \"{}\" it would replace.", file_name(from), file_name(to))));
        }
        if !self.exists(to).await? {
            return self.rename(from, to, turns).await;
        }
        self.replace_existing(to, self.rename(from, to, turns)).await
    }

    /// Put something in the place of `to`, which exists, with `put_in`. The old one is moved
    /// aside, not deleted, until the new one is in its place: if that fails, it goes back and
    /// nothing is lost.
    async fn replace_existing(&self, to: &str, put_in: impl Future<Output = Result<(), OpError>>) -> Result<(), OpError> {
        let aside = copy_partial_path(to, &crate::model::new_id());
        self.sftp.rename(to, aside.as_str()).await.map_err(|e| {
            let mut err = OpError::from(e).at(to);
            if err.kind == ErrorKind::Connection {
                // Only the answer may have been lost: say where to look for it then.
                err.message = format!("{}. If \"{}\" is gone, it is kept as {aside}", err.message, file_name(to));
            }
            err
        })?;
        if let Err(mut err) = put_in.await {
            if let Err(restore) = self.sftp.rename(aside.as_str(), to).await {
                // Nothing removes it later: say where the original is, so it can be found.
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

    /// Copy a file or folder to `to` on the server. Uses `cp` there; without a shell, the data
    /// goes through this connection instead. With `replace`, what is at `to` is replaced once
    /// the copy is complete (as [`Self::rename_replacing`] does); otherwise it fails the copy.
    ///
    /// Like an upload, the copy is made to a partial file or folder next to `to` and renamed
    /// into place once complete; on any failure the partial is removed. So a `cp` that stops
    /// halfway (a folder it can't read, a full disk) or a dropped connection never leaves a
    /// truncated copy that looks finished, and a retry isn't refused as already existing.
    async fn copy(&self, from: &str, to: &str, replace: bool, turns: &Turns<'_>) -> Result<(), OpError> {
        // Into itself: without `cp` (which refuses), each copied level would be copied again.
        if is_within(to, from) {
            return Err(OpError::new(ErrorKind::Other, format!("\"{}\" can't be copied into itself.", file_name(from))));
        }
        let (exists, source) = tokio::join!(self.exists(to), self.sftp.symlink_metadata(from));
        let exists = exists?;
        if exists && !replace {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{}\" already exists in {}", file_name(to), parent(to).unwrap_or_default())));
        }
        if exists && is_within(from, to) {
            return Err(OpError::new(ErrorKind::Other, format!("\"{}\" is inside the \"{}\" it would replace.", file_name(from), file_name(to))));
        }
        let small = source.is_ok_and(|attrs| {
            attrs.permissions.is_some_and(|m| m & S_IFMT == S_IFREG) && attrs.size.is_some_and(|size| size <= SMALL_COPY)
        });
        let _turn = if small { None } else { Some(turns.large().await?) };
        let partial = copy_partial_path(to, &crate::model::new_id());
        let result = async {
            self.copy_new(from, &partial, small, turns).await?;
            if exists {
                // The old one stays as it was until the copy is in its place.
                self.rename_replacing(&partial, to, turns).await
            } else {
                self.sftp.rename(partial.as_str(), to).await.map_err(|e| OpError::from(e).at(to))
            }
        }
        .await;
        if result.is_err() {
            self.remove_partial_copy(&partial).await;
        }
        result
    }

    /// Remove what a failed copy left at `partial`. `cp -p` copies a folder it can't read as
    /// an empty one with the same permissions, which SFTP can't list to remove; `rm` there can.
    async fn remove_partial_copy(&self, partial: &str) {
        let err = match self.remove(partial).await {
            // Nothing there when the source couldn't even be read.
            Ok(()) => return,
            Err(err) if err.kind == ErrorKind::NotFound => return,
            Err(err) => err,
        };
        if let Ok(out) = self.exec_posix(&[partial], &format!("rm -rf -- {}", shell_quote(partial))).await
            && out.code == Some(0)
        {
            return;
        }
        log::warn!("removing the partial copy {partial}: {err}");
    }

    /// Copy to `to`, where nothing is: with `cp` on the server, or through this connection.
    /// `small`: a small file, which may be copied next to the job's others.
    async fn copy_new(&self, from: &str, to: &str, small: bool, turns: &Turns<'_>) -> Result<(), OpError> {
        let copy = || async { self.exec_posix(&[from, to], &format!("cp -Rp -- {} {}", shell_quote(from), shell_quote(to))).await };
        let mut copied = None;
        if small {
            let _turn = turns.shell(false).await?;
            let _small = self.small_copies.acquire().await.expect("never closed");
            copied = Some(copy().await).filter(|copied| !matches!(copied, Err(err) if err.kind == ErrorKind::Unsupported));
        }
        // A server that allows few sessions may have refused one next to the others: alone, it is
        // refused only if commands don't run there.
        let copied = match copied {
            Some(copied) => copied,
            None => {
                let _alone = turns.shell(true).await?;
                copy().await
            }
        };
        match copied {
            Ok(out) if out.code == Some(0) => Ok(()),
            // No cp on the server.
            Ok(out) if out.code == Some(127) => self.copy_tree(from, to).await,
            // Nothing was even begun. Commands may see other paths than SFTP does (on a NAS whose SFTP
            // starts in a list of its shared folders): what SFTP can read is there all the same.
            Ok(_) if matches!(self.exists(to).await, Ok(false)) && matches!(self.exists(from).await, Ok(true)) => self.copy_tree(from, to).await,
            Ok(out) => Err(OpError::from_message(out.stderr.lines().next().unwrap_or_default()).at(from)),
            Err(err) if err.kind == ErrorKind::Unsupported => self.copy_tree(from, to).await,
            Err(err) => Err(err),
        }
    }

    /// Copy through this connection: the folders a level at a time, then the files side by side.
    async fn copy_tree(&self, from: &str, to: &str) -> Result<(), OpError> {
        let attrs = self.sftp.metadata(from).await.map_err(|e| OpError::from(e).at(from))?;
        if !is_dir_mode(attrs.permissions) {
            if is_special(attrs.permissions) {
                return Err(OpError::new(ErrorKind::Unsupported, format!("\"{}\" is not a regular file, so it can't be copied.", file_name(from))));
            }
            return self.copy_file(from, to, &attrs, &Progress::default()).await;
        }
        let mut level = vec![(from.to_string(), to.to_string())];
        let mut files = vec![];
        let mut plan = PlanSize::default();
        while !level.is_empty() {
            let listed: Vec<Vec<(String, String, FileAttributes)>> = futures::stream::iter(level)
                .map(|(src, dst)| async move {
                    self.sftp.create_dir(&dst).await.map_err(|e| OpError::from(e).at(&dst))?;
                    let read = self.read_dir_in_turn(&src).await?;
                    let children = futures::stream::iter(read)
                        .map(|(name, attrs)| {
                            let (child, copy) = (join(&src, &name), join(&dst, &name));
                            async move { Ok::<_, OpError>(self.copied_attrs(&child, attrs).await?.map(|attrs| (child, copy, attrs))) }
                        })
                        .buffered(PARALLEL)
                        .try_filter_map(|child| futures::future::ready(Ok(child)));
                    children.try_collect().await
                })
                .buffer_unordered(PARALLEL)
                .try_collect()
                .await?;
            level = vec![];
            for (src, dst, attrs) in listed.into_iter().flatten() {
                plan.add([src.as_str(), dst.as_str()].into_iter())?;
                if is_dir_mode(attrs.permissions) {
                    level.push((src, dst));
                } else {
                    files.push((src, dst, attrs));
                }
            }
        }
        // The first file that fails cancels the others, and those end before this does: what they
        // asked for mustn't reach the server after the copy is removed again.
        let progress = &Progress::default();
        let jobs = files.into_iter().map(|(src, dst, attrs)| async move {
            self.copy_file(&src, &dst, &attrs, progress).await.inspect_err(|_| progress.cancel())
        });
        all_started(jobs, PARALLEL).await
    }

    /// The attributes to copy an item of a folder by, following a link to a file. `None`: a link
    /// to a folder (they can loop) or to nothing, or a pipe or device, left out as in downloads.
    async fn copied_attrs(&self, path: &str, attrs: FileAttributes) -> Result<Option<FileAttributes>, OpError> {
        let attrs = if is_link_mode(attrs.permissions) {
            self.sftp.metadata(path).await.ok().filter(|target| !is_dir_mode(target.permissions))
        } else if attrs.permissions.is_some() {
            Some(attrs)
        } else {
            // The listing didn't say what it is.
            Some(self.sftp.metadata(path).await.map_err(|e| OpError::from(e).at(path))?)
        };
        Ok(attrs.filter(|attrs| !is_special(attrs.permissions)))
    }

    /// Copy one file through this connection to `to`, where nothing is.
    async fn copy_file(&self, from: &str, to: &str, attrs: &FileAttributes, progress: &Progress) -> Result<(), OpError> {
        // Open twice on the server: to read and to write.
        let _room = self.take_room(2, attrs.size.unwrap_or(0), progress).await?;
        progress.check()?;
        // Both answers are waited for even if one is an error: a file made after the copy is given up
        // and removed again would stay.
        let (input, output) = tokio::join!(self.open_download(from, attrs.size), self.create_upload(to));
        let (input, output) = (input?, output?);
        input.copy_to_remote(&output.handle, from, to, progress).await?;
        // Before the room for another file is given back.
        input.handle.close_soon().await;
        let has_mode = output.handle.close(attrs.permissions).await.map_err(|e| OpError::from(e).at(to))?;
        if let Some(mode) = attrs.permissions.filter(|_| !has_mode) {
            let _ = self.set_mode(to, mode).await;
        }
        Ok(())
    }

    /// Room for a file of `size` among the connection's transfers: a slot for each of the
    /// `handles` it opens and its share of the budget. Waits while others use them (shown as
    /// waiting), and gives up when the transfer is canceled meanwhile.
    async fn take_room(&self, handles: u32, size: u64, progress: &Progress) -> Result<Room<'_>, OpError> {
        let kib = budget_kib(size);
        if let Ok(slot) = self.slots.try_acquire_many(handles)
            && let Ok(budget) = self.budget.try_acquire_many(kib)
        {
            return Ok(Room { _slot: slot, _budget: budget });
        }
        progress.waiting.fetch_add(1, Ordering::Relaxed);
        let acquire = async {
            let slot = self.slots.acquire_many(handles).await.expect("never closed");
            let budget = self.budget.acquire_many(kib).await.expect("never closed");
            Room { _slot: slot, _budget: budget }
        };
        let result = tokio::select! {
            biased;
            () = progress.cancelled() => Err(OpError::canceled()),
            room = acquire => Ok(room),
        };
        progress.waiting.fetch_sub(1, Ordering::Relaxed);
        result
    }

    /// List a folder for a transfer or delete, taking one of the connection's open-file slots
    /// for it (a listing holds the folder open on the server).
    async fn read_dir_in_turn(&self, dir: &str) -> Result<Vec<(String, FileAttributes)>, OpError> {
        let _slot = self.slots.acquire().await.expect("never closed");
        self.read_dir(dir).await
    }

    /// Everything in a folder, up to the limits on a listing (see [`download_watch::list`]).
    async fn read_dir(&self, dir: &str) -> Result<Vec<(String, FileAttributes)>, OpError> {
        let listing = async { self.sftp.read_dir(dir).await.map_err(OpError::from) };
        download_watch::list(&self.sftp.receive_activity, listing).await.map_err(|e| e.at(dir))
    }

    fn claim_upload(&self, target: &str, name: &str, remote_dir: &str) -> Result<UploadClaim<'_>, OpError> {
        let mut set = self.uploading.lock().unwrap_or_else(|e| e.into_inner());
        if !set.insert(target.to_string()) {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{name}\" is already being uploaded to {remote_dir}")));
        }
        Ok(UploadClaim { set: &self.uploading, path: target.to_string() })
    }

    async fn set_mode(&self, path: &str, mode: u32) -> Result<(), OpError> {
        self.sftp.set_metadata(path, mode_attrs(mode)).await.map_err(OpError::from)
    }

    // ---- downloads ----------------------------------------------------------------

    /// Download a file or folder into `local_dir`. Returns where it was saved: under its own
    /// name, or "name (1)" when that is taken, so nothing local is overwritten.
    pub async fn download(&self, remote_path: &str, local_dir: &Path, progress: &Progress) -> Result<PathBuf, OpError> {
        let mut state = DownloadState::default();
        progress.start_at(0);
        let result = self.download_attempt(remote_path, local_dir, progress, &mut state).await;
        state.after(&result, progress).await;
        result
    }

    /// Download what goes on to a server from here, and what of it can't be kept here.
    async fn download_staged(&self, remote_path: &str, staging: &Path, progress: &Progress) -> Result<(PathBuf, Origin), OpError> {
        let mut state = DownloadState::staged();
        progress.start_at(0);
        let result = self.download_attempt(remote_path, staging, progress, &mut state).await;
        state.after(&result, progress).await;
        result.map(|local| (local, state.origin.take().unwrap_or_default()))
    }

    async fn download_attempt(
        &self, remote_path: &str, local_dir: &Path, progress: &Progress, state: &mut DownloadState,
    ) -> Result<PathBuf, OpError> {
        // The first one on a connection starts the channel for it meanwhile.
        self.warm_up();
        let attrs = self.sftp.metadata(remote_path).await.map_err(|e| OpError::from(e).at(remote_path))?;
        let name = local_file_name(file_name(remote_path));
        if is_dir_mode(attrs.permissions) {
            state.discard().await;
            return self.download_dir(remote_path, local_dir, &name, progress, state.origin.as_mut()).await;
        }
        if is_special(attrs.permissions) {
            return Err(OpError::new(ErrorKind::Unsupported, format!("\"{}\" is not a regular file, so it can't be downloaded.", file_name(remote_path))));
        }
        // Wait for room among the connection's other transfers before opening anything.
        let room = self.take_room(1, attrs.size.unwrap_or(0), progress).await?;
        progress.check()?;
        // Open the remote file before creating anything here: no access, no file.
        let input = self.open_download(remote_path, attrs.size).await?;
        progress.total.store(attrs.size.unwrap_or(0), Ordering::Relaxed);
        let keep = state.keep;
        let revision = attrs.size.zip(attrs.mtime).map(|(size, mtime)| Revision { size, modified: (i64::from(mtime), 0) });
        let partial = if let Some(partial) = state.reusable(local_dir, "sftp", remote_path, revision.as_ref())
            && let Some((start, overlap)) = partial.overlap(false).await?
        {
            input.matches_overlap(start, &overlap, remote_path, progress).await?.then_some(partial)
        } else {
            None
        };
        let partial = match partial {
            Some(partial) => partial,
            None => state.reserve(local_dir, &name, "sftp", remote_path, revision).await?,
        };
        let offset = partial.length;
        if offset > 0 {
            partial.position(offset).await?;
            progress.start_at(offset);
        }
        let (output, local) = partial.writer();
        let result = input.copy_to(offset, output, remote_path, local, progress).await.and_then(|()| {
            if attrs.size.is_some_and(|size| progress.completed() < size) {
                Err(OpError::new(ErrorKind::Connection, "The file ended before its reported size").at(remote_path))
            } else {
                Ok(())
            }
        });
        // Close the read handle and free the slot, so the next file can start while this one syncs
        // locally.
        drop(input);
        drop(room);
        if let Err(e) = result {
            if keep && !matches!(e.kind, ErrorKind::Canceled | ErrorKind::Local) {
                partial.checkpoint(progress).await?;
            }
            return Err(e);
        }
        if let Some(origin) = &mut state.origin {
            origin.note("", "", attrs.permissions);
        }
        state.finish(attrs.permissions, progress).await
    }

    async fn open_paced_channel(handle: &Handle<Client>, limits: Option<Limits>) -> Option<PacedChannel> {
        match tokio::time::timeout(OPEN_TIMEOUT, PacedChannel::open(handle, limits)).await {
            Ok(Ok(paced)) => Some(paced),
            Ok(Err(err)) => {
                log::warn!("Transfers share the SFTP channel: a second one did not open: {err:#}");
                None
            }
            Err(_) => {
                log::warn!("Transfers share the SFTP channel: a second one did not open in time");
                None
            }
        }
    }

    /// Start opening the transfers' channel, unless it is there. It goes on even if the transfer that
    /// wanted it fails.
    fn warm_up(&self) {
        if !self.paced.initialized() {
            let (paced, handle, limits) = (self.paced.clone(), self.handle.clone(), self.limits);
            tokio::spawn(async move { paced.get_or_init(|| Self::open_paced_channel(&handle, limits)).await; });
        }
    }

    /// The channel transfers use: one of their own, or the only one there is.
    async fn paced_channel(&self) -> &PacedChannel {
        self.paced.get_or_init(|| Self::open_paced_channel(&self.handle, self.limits)).await.as_ref().unwrap_or(&self.sftp)
    }

    /// Create a new remote file to upload to.
    async fn create_upload(&self, path: &str) -> Result<PacedUpload<'_>, OpError> {
        let channel = self.paced_channel().await;
        let handle = channel.open_file(path, NEW_REMOTE_FILE).await?;
        Ok(PacedUpload { channel, handle })
    }

    /// Open a remote file to download.
    async fn open_download(&self, path: &str, size: Option<u64>) -> Result<PacedFile<'_>, OpError> {
        let channel = self.paced_channel().await;
        let handle = channel.open_file(path, OpenFlags::READ).await?;
        Ok(PacedFile { channel, handle, size })
    }

    async fn download_dir(
        &self, remote_path: &str, local_dir: &Path, name: &str, progress: &Progress, origin: Option<&mut Origin>,
    ) -> Result<PathBuf, OpError> {
        // Walk first: an unreadable folder fails before anything is written, and the
        // progress bar knows the total. Open the transfer channel during the scan so a
        // cold folder download doesn't wait for the channel and the scan back to back.
        progress.check()?;
        self.warm_up();
        let (dirs, attrs) = self.plan_download_dir(remote_path, progress).await?;
        let mut files: Vec<(String, u64)> = vec![];
        // The remote mode of each file, by its path in the folder.
        let mut modes: HashMap<String, u32> = HashMap::new();
        for (rel, attrs) in attrs {
            if let Some(mode) = attrs.permissions {
                modes.insert(rel.clone(), mode);
            }
            files.push((rel, attrs.size.unwrap_or(0)));
        }
        progress.check()?;
        // Sizes as the server says: added up without overflowing.
        progress.total.store(files.iter().fold(0u64, |sum, (_, s)| sum.saturating_add(*s)), Ordering::Relaxed);
        tokio::fs::create_dir_all(local_dir).await.map_err(|e| OpError::local(&e, local_dir))?;
        let (target, partial, _) = reserve_local(local_dir, name, true).await?;
        let result = async {
            // Named up front, not as the files arrive: they download side by side.
            let (local_dirs, local_files) = map_download_names(&dirs, &files, ignores_case(&partial));
            if let Some(origin) = origin {
                local_dirs.iter().for_each(|(rel, local)| origin.note(local, rel, None));
                local_files.iter().for_each(|(rel, local, _)| origin.note(local, rel, modes.get(rel).copied()));
            }
            create_download_dirs(&partial, &local_dirs).await?;
            let partial = &partial;
            let modes = &modes;
            let jobs = local_files
                .into_iter()
                .map(|(rel, local_rel, size)| async move {
                    let room = self.take_room(1, size, progress).await?;
                    progress.check()?;
                    let remote = join(remote_path, &rel);
                    let local = join_rel(partial, &local_rel);
                    let input = self.open_download(&remote, Some(size)).await?;
                    let mut output = create_download_file(&local).await?;
                    input.copy_to(0, &mut output, &remote, &local, progress).await?;
                    // Closed in its turn, without waiting for the server to confirm.
                    drop(input);
                    drop(room);
                    // Written and closed before the folder is renamed (Windows can't rename a
                    // folder with an open file in it). Not synced to disk one by one: with
                    // thousands of small files that costs more than the transfer.
                    output.flush().await.map_err(|e| OpError::local(&e, &local))?;
                    // As for a single file: one that ended early isn't taken for complete.
                    let written = output.metadata().await.map_err(|e| OpError::local(&e, &local))?.len();
                    if written < size {
                        return Err(OpError::new(ErrorKind::Connection, "The file ended before its reported size").at(&remote));
                    }
                    drop(output);
                    set_local_mode(&local, modes.get(&rel).copied()).await;
                    Ok(())
                });
            all(jobs, self.parallel).await?;
            finish_local(partial, &target).await
        }
        .await;
        if result.is_err() {
            discard_partial_folder(partial).await;
        }
        result
    }

    /// Gather relative paths and file attributes. Links can never add folders to the walk.
    async fn plan_download_dir(&self, root: &str, progress: &Progress) -> Result<(Vec<String>, Vec<(String, FileAttributes)>), OpError> {
        let (dirs, mut files) = walk_download_dirs(progress, self.parallel, |rel| async move {
            let dir = if rel.is_empty() { root.to_string() } else { join(root, &rel) };
            let read = self.read_dir_in_turn(&dir).await?;
            Ok(read.into_iter().map(|(name, attrs)| {
                let file = (!is_dir_mode(attrs.permissions)).then_some(attrs);
                (join(&rel, &name), file)
            }).collect())
        }).await?;
        // Resolve links in parallel after the scan. A long list of links in one folder
        // should neither delay other listings nor cost one round trip per link.
        let mut links = vec![];
        files.retain(|(rel, attrs)| {
            if is_link_mode(attrs.permissions) {
                links.push(rel.clone());
                false
            } else {
                true
            }
        });
        let targets = futures::stream::iter(links)
            .map(|rel| async move {
                progress.check()?;
                Ok::<_, OpError>(self.sftp.metadata(&join(root, &rel)).await.ok().map(|attrs| (rel, attrs)))
            })
            .buffer_unordered(LOOKUPS)
            .try_filter_map(|target| futures::future::ready(Ok(target)))
            .try_collect::<Vec<_>>()
            .await?;
        files.extend(targets);
        files.retain(|(_, attrs)| attrs.permissions.is_none_or(|m| m & S_IFMT == S_IFREG));
        Ok((dirs, files))
    }

    // ---- uploads ------------------------------------------------------------------

    /// Upload a local file or folder into `remote_dir` as `name`. With `replace`, an existing
    /// file or folder of that name is replaced once the upload is complete; otherwise an
    /// existing one fails the upload.
    pub async fn upload(&self, local: &Path, remote_dir: &str, name: &str, replace: bool, progress: &Progress) -> Result<String, OpError> {
        self.upload_from(local, remote_dir, name, replace, progress, None).await
    }

    /// Upload `local`, which was downloaded from `origin` only to be uploaded if there is one: it
    /// gets the names and permissions it has there.
    async fn upload_from(
        &self, local: &Path, remote_dir: &str, name: &str, replace: bool, progress: &Progress, origin: Option<&Origin>,
    ) -> Result<String, OpError> {
        // Claimed before anything else, so of two uploads to the same place the first wins.
        let target = join(remote_dir, name);
        let _claim = self.claim_upload(&target, name, remote_dir)?;
        // Warm up the paced transfer channel while walking local files and stating the target
        // so a cold upload doesn't pay those round trips back to back.
        self.warm_up();
        // Off the SSH runtime's few threads: walking a large folder blocks for a while, and
        // every terminal on the runtime would freeze meanwhile. Overlap with the target LSTAT.
        let walk = local.to_path_buf();
        let walk_fut = async move {
            tokio::task::spawn_blocking(move || plan_local_checked(&walk))
                .await
                .map_err(|err| OpError::new(ErrorKind::Other, format!("Stopped unexpectedly: {err}")))?
        };
        let (walk_res, stat_res) = tokio::join!(walk_fut, self.sftp.symlink_metadata(target.as_str()));
        let (plan, unread) = walk_res?;
        progress.total.store(plan.iter().map(|(_, size)| size.unwrap_or(0)).sum(), Ordering::Relaxed);
        let existing = match stat_res {
            Ok(attrs) => Some(attrs),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => None,
            Err(e) => return Err(OpError::from(e).at(&target)),
        };
        if existing.is_some() && !replace {
            return Err(OpError::new(ErrorKind::Exists, format!("\"{name}\" already exists in {remote_dir}")));
        }
        if let (Some(_), Some(unread)) = (&existing, &unread) {
            return Err(unread_error(name, unread));
        }
        // A file replaced by a file keeps its remote permissions (an executable script stays
        // executable); a folder, even an empty one, keeps its own. Knowing this ahead of time
        // avoids sending a redundant SETSTAT for the local mode first.
        let replace_mode = existing
            .as_ref()
            .filter(|attrs| matches!(plan.as_slice(), [(_, Some(_))]) && !is_dir_mode(attrs.permissions) && !is_link_mode(attrs.permissions))
            .and_then(|attrs| attrs.permissions);
        // Its own partial: another window's or tab's upload of the same name (which this
        // connection's claim doesn't see) writes to another.
        let partial = copy_partial_path(&target, &crate::model::new_id());
        let remote_of = |rel: &str| if rel.is_empty() { partial.clone() } else { join(&partial, origin.map_or(rel, |origin| origin.name(rel))) };
        let result = async {
            // Folders first, a level at a time (each needs its parent), then the files.
            let mut folders: Vec<&str> = plan.iter().filter(|(_, size)| size.is_none()).map(|(rel, _)| rel.as_str()).collect();
            folders.sort_by_key(|rel| depth(rel));
            for level in folders.chunk_by(|a, b| depth(a) == depth(b)) {
                progress.check()?;
                let jobs: Vec<_> = level
                    .iter()
                    .map(|rel| {
                        let remote = remote_of(rel);
                        async move { self.sftp.create_dir(remote.as_str()).await.map_err(|e| OpError::from(e).at(&remote)) }
                    })
                    .collect();
                all(jobs, self.parallel).await?;
            }
            let jobs: Vec<_> = plan
                .iter()
                .filter_map(|(rel, size)| size.map(|size| (rel, size)))
                .map(|(rel, size)| {
                    let remote = remote_of(rel);
                    async move {
                        let _room = self.take_room(1, size, progress).await?;
                        progress.check()?;
                        // The real local name: only download targets get Windows-safe names.
                        let local_path = join_rel(local, rel);
                        let mut input = tokio::fs::File::open(&local_path).await.map_err(|e| OpError::local(&e, &local_path))?;
                        let output = self.create_upload(&remote).await.map_err(|e| e.at(remote_dir))?;
                        let mode = match origin {
                            _ if replace_mode.is_some() => None,
                            Some(origin) => origin.mode(rel),
                            None => unusual_mode(&input).await,
                        };
                        let has_mode = output.send(&mut input, size, mode, &local_path, &remote, progress).await?;
                        if let Some(mode) = mode.filter(|_| !has_mode)
                            && let Err(err) = self.set_mode(&remote, mode).await
                        {
                            log::warn!("Could not set the permissions of {remote}: {err}");
                        }
                        Ok(())
                    }
                })
                .collect();
            all(jobs, self.parallel).await?;
            progress.check()?;
            if existing.is_none() {
                self.sftp.rename(partial.as_str(), target.as_str()).await.map_err(|e| OpError::from(e).at(&target))?;
                return Ok(target.clone());
            }
            if let Some(mode) = replace_mode {
                let _ = self.set_mode(&partial, mode).await;
            }
            let put_in = async { self.sftp.rename(partial.as_str(), target.as_str()).await.map_err(|e| OpError::from(e).at(&target)) };
            self.replace_existing(&target, put_in).await?;
            Ok(target.clone())
        }
        .await;
        if result.is_err() {
            // Files the others of a folder just asked for come before this answer. Made later, one
            // would keep the partial folder from being removed.
            if let Some(Some(channel)) = self.paced.get() {
                let _ = timed_request(channel.symlink_metadata(&partial)).await;
            }
            let _ = self.remove(&partial).await;
        }
        result
    }
}

/// The permission bits to give the uploaded copy of `input` when they aren't the usual 0644, so
/// an uploaded script stays executable and a private file stays private. The server gives new
/// files its own default mode. Windows has no such bits.
#[cfg(unix)]
async fn unusual_mode(input: &tokio::fs::File) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    // No setuid, setgid or sticky bits: those are the server admin's to give.
    let mode = input.metadata().await.ok()?.permissions().mode() & 0o777;
    (mode != 0o644).then_some(mode)
}

#[cfg(not(unix))]
async fn unusual_mode(_input: &tokio::fs::File) -> Option<u32> {
    None
}

/// Whether `path` is already a normalized absolute path (no `.`, `..`, or repeated `/`), so
/// `list` can pipeline `REALPATH`, `STAT` and `OPENDIR` in a single round trip.
fn is_clean_absolute(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && !path.ends_with('/')
            && path.split('/').skip(1).all(|seg| !matches!(seg, "" | "." | "..")))
}

/// The folder `from` and `to` are both in, if their names differ only in upper and lower case.
fn differs_in_case(from: &str, to: &str) -> Option<String> {
    let dir = parent(from)?;
    (from != to && parent(to).as_ref() == Some(&dir) && file_name(from).to_lowercase() == file_name(to).to_lowercase()).then_some(dir)
}

/// Whether a folder that lists `names` has `from` in it and nothing called just like `to`.
fn only_name<'a>(from: &str, to: &str, names: impl Iterator<Item = &'a str>) -> bool {
    let (from, to) = (file_name(from), file_name(to));
    let mut found = false;
    for name in names {
        if name == to {
            return false;
        }
        found |= name == from;
    }
    found
}

/// Whether remote path `path` is `dir` or inside it.
fn is_within(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir || dir.is_empty() || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// The longest name file systems take nearly everywhere, in bytes. A partial's name is longer
/// than the item's own, so one near the limit is cut short to fit.
const MAX_NAME: usize = 255;

/// The partial file or folder a copy or upload on the server is written to:
/// ".name.<id>.komando-part" next to `to`. The id keeps it apart from any other copy's or
/// upload's of the same name, from this connection or another.
fn copy_partial_path(to: &str, id: &str) -> String {
    let end = format!(".{id}{PARTIAL_SUFFIX}");
    let name = file_name(to);
    let name = format!(".{}{end}", &name[..name.floor_char_boundary(MAX_NAME - 1 - end.len())]);
    match parent(to) {
        Some(dir) => join(&dir, &name),
        None => name,
    }
}

/// The partial file a download is written to: "name.ext.komando-part" next to `target`.
fn partial_path(target: &Path) -> PathBuf {
    target.with_file_name(partial_name(&target.file_name().unwrap_or_default().to_string_lossy()))
}

/// The name of the partial for a download called `name`. One too long for it is cut short, with
/// a digest of the whole name so that names starting alike still have partials of their own.
fn partial_name(name: &str) -> String {
    if name.len() + PARTIAL_SUFFIX.len() <= MAX_NAME {
        return format!("{name}{PARTIAL_SUFFIX}");
    }
    use sha2::Digest as _;
    let end = format!("~{}{PARTIAL_SUFFIX}", crate::text::hex(&sha2::Sha256::digest(name.as_bytes())[..8]));
    format!("{}{end}", &name[..name.floor_char_boundary(MAX_NAME - end.len())])
}

/// Whether the folder holding the partial folder `partial` takes names that differ only in case
/// as one: always on Windows, usually on macOS, hardly ever on Linux (a USB stick, a share).
fn ignores_case(partial: &Path) -> bool {
    let other = partial.file_name().unwrap_or_default().to_string_lossy().replace(PARTIAL_SUFFIX, &PARTIAL_SUFFIX.to_uppercase());
    cfg!(windows) || partial.with_file_name(other).exists()
}

// If a reservation future is dropped while the blocking job runs, its result still
// cleans up the claimed partial. Completed reservations are handed to the transfer.
struct LocalReservation {
    target: PathBuf,
    partial: PathBuf,
    file: Option<std::fs::File>,
    folder: bool,
    handed_off: bool,
}

impl Drop for LocalReservation {
    fn drop(&mut self) {
        if !self.handed_off {
            drop(self.file.take());
            if self.folder {
                let _ = std::fs::remove_dir(&self.partial);
            } else {
                let _ = std::fs::remove_file(&self.partial);
            }
        }
    }
}

/// Claim a free name in `dir` for a download: create its partial file (or folder) so that no
/// other download can take the same name, even one started at the same moment. Returns the
/// final path, the partial path, and the partial file when it is one.
async fn reserve_local(dir: &Path, name: &str, folder: bool) -> Result<(PathBuf, PathBuf, Option<tokio::fs::File>), OpError> {
    let (dir, name) = (dir.to_path_buf(), name.to_string());
    // Filesystem enumeration and exclusive creation must not block the SSH executor.
    let mut reserved = tokio::task::spawn_blocking(move || {
        let claim = |candidate: &str| -> std::io::Result<LocalReservation> {
            let target = dir.join(candidate);
            if target.try_exists()? {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            let partial = partial_path(&target);
            let file = if folder {
                std::fs::create_dir(&partial).map(|()| None)
            } else {
                std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&partial).map(Some)
            }.map_err(|error| {
                // Windows reports AccessDenied when CREATE_NEW races with a directory
                // claiming the partial path. Confirm the collision before choosing a new
                // name; genuine permission errors must still reach the user.
                if error.kind() == std::io::ErrorKind::PermissionDenied && partial.try_exists().unwrap_or(false) {
                    std::io::Error::from(std::io::ErrorKind::AlreadyExists)
                } else {
                    error
                }
            })?;
            let reserved = LocalReservation { target, partial, file, folder, handed_off: false };
            // A download of this name may have renamed its partial onto the target between
            // the check above and the claim, freeing the partial name. Look again, or this
            // reservation would later be renamed over that file or onto a name another took.
            if reserved.target.try_exists()? {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            Ok(reserved)
        };
        // On Windows, a name that other downloads are giving up or renaming onto at this
        // moment can be refused with AccessDenied for a while (a file pending deletion, or
        // one a scanner holds). Move on to another name then, but not forever: a folder
        // that refuses every name is a real permission problem the user must see.
        let mut refused = 0;
        let mut skip = |e: &std::io::Error| {
            let busy = cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied && refused < 16;
            refused += usize::from(busy);
            e.kind() == std::io::ErrorKind::AlreadyExists || busy
        };
        // Most names are unused: don't enumerate a potentially huge folder for those.
        match claim(&name) {
            Ok(reserved) => return Ok(reserved),
            Err(e) if skip(&e) => {}
            Err(e) => return Err(OpError::local(&e, &dir.join(&name))),
        }
        // One directory snapshot instead of two metadata calls per existing name on
        // every retry. Exclusive creation below still handles simultaneous downloads.
        let mut taken: HashSet<_> = std::fs::read_dir(&dir)
            .map_err(|e| OpError::local(&e, &dir))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<std::io::Result<_>>()
            .map_err(|e| OpError::local(&e, &dir))?;
        loop {
            let candidate = unique_name(&name, |n| {
                taken.contains(std::ffi::OsStr::new(n)) || taken.contains(std::ffi::OsStr::new(&partial_name(n)))
            });
            match claim(&candidate) {
                Ok(reserved) => return Ok(reserved),
                Err(e) if skip(&e) => {
                    taken.insert(std::ffi::OsString::from(candidate));
                }
                Err(e) => return Err(OpError::local(&e, &dir.join(candidate))),
            }
        }
    }).await.map_err(|e| OpError::new(ErrorKind::Other, e.to_string()))??;
    reserved.handed_off = true;
    Ok((reserved.target.clone(), reserved.partial.clone(), reserved.file.take().map(tokio::fs::File::from_std)))
}

/// Run `jobs`, up to `at_once` at a time; the first error stops the rest.
async fn all<F: Future<Output = Result<(), OpError>>>(jobs: impl IntoIterator<Item = F>, at_once: usize) -> Result<(), OpError> {
    futures::stream::iter(jobs).buffer_unordered(at_once).try_collect::<Vec<()>>().await.map(drop)
}

/// Run `jobs`, up to `at_once` at a time. The first error starts no more of them, and is returned
/// once those running have ended.
async fn all_started<F: Future<Output = Result<(), OpError>>>(
    jobs: impl IntoIterator<Item = F>, at_once: usize,
) -> Result<(), OpError> {
    let mut jobs = jobs.into_iter();
    let mut running: futures::stream::FuturesUnordered<F> = jobs.by_ref().take(at_once).collect();
    let mut result = Ok(());
    while let Some(ended) = running.next().await {
        result = result.and(ended);
        if result.is_ok() {
            running.extend(jobs.next());
        }
    }
    result
}

/// What a list of a folder's contents takes in memory, roughly. A server can make up folders
/// without an end.
#[derive(Default)]
struct PlanSize(usize);

impl PlanSize {
    const LIMIT: usize = 1024 * 1024 * 1024;

    fn add<'a>(&mut self, paths: impl Iterator<Item = &'a str>) -> Result<(), OpError> {
        self.0 += paths.map(|path| 2 * path.len() + 128).sum::<usize>();
        if self.0 > Self::LIMIT {
            return Err(OpError::new(ErrorKind::Other, "This folder has too many items to work through at once"));
        }
        Ok(())
    }
}

/// Plan a folder download, starting more listings as soon as any of them finishes.
/// `list` gives each child as a path relative to the root, with `None` for folders.
async fn walk_download_dirs<T, F>(
    progress: &Progress,
    at_once: usize,
    list: impl Fn(String) -> F,
) -> Result<(Vec<String>, Vec<(String, T)>), OpError>
where
    F: Future<Output = Result<Vec<(String, Option<T>)>, OpError>>,
{
    progress.check()?;
    let mut dirs = vec![String::new()];
    let mut files = vec![];
    let mut queued = VecDeque::new();
    let mut active = futures::stream::FuturesUnordered::new();
    active.push(list(String::new()));
    let mut plan = PlanSize::default();
    while let Some(result) = active.next().await {
        let checked = result.and_then(|entries| {
            progress.check()?;
            plan.add(entries.iter().map(|(rel, _)| rel.as_str()))?;
            Ok(entries)
        });
        let entries = match checked {
            Ok(entries) => entries,
            Err(err) => {
                // Let started listings close their directory handles before returning.
                while active.next().await.is_some() {}
                return Err(err);
            }
        };
        for (rel, file) in entries {
            if let Some(file) = file {
                files.push((rel, file));
            } else {
                queued.push_back(rel.clone());
                dirs.push(rel);
            }
        }
        while active.len() < at_once {
            let Some(rel) = queued.pop_front() else { break };
            active.push(list(rel));
        }
    }
    Ok((dirs, files))
}

/// How deep a relative path is: 0 for the top ("").
fn depth(rel: &str) -> usize {
    if rel.is_empty() { 0 } else { rel.matches('/').count() + 1 }
}

/// A file's share of the connection's budget: its size, up to what one file can have in
/// flight at once, and at least 1 KiB.
fn budget_kib(size: u64) -> u32 {
    let in_flight = (PIPELINE * REQUEST_KIB) as u64;
    (size / 1024).clamp(1, in_flight.min(BUDGET_KIB as u64)) as u32
}

/// `rel` ("a/b", or "" for `base` itself) below `base`, with its names as they are: a local
/// source for an upload, or a download target already named by `map_download_names`.
fn join_rel(base: &Path, rel: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    path.extend(rel.split('/').filter(|p| !p.is_empty()));
    path
}

async fn create_download_dirs(base: &Path, dirs: &[(String, String)]) -> Result<(), OpError> {
    // The root is already reserved. Every other directory must be new. The names are made
    // distinct by `map_download_names`; this is the backstop should that ever miss one.
    for (_, rel) in dirs.iter().filter(|(_, rel)| !rel.is_empty()) {
        let dir = join_rel(base, rel);
        tokio::fs::create_dir(&dir).await.map_err(|e| download_local_error(&e, &dir))?;
    }
    Ok(())
}

/// Give a downloaded file the remote file's permission bits, so an executable script stays
/// executable and a private file stays private. Windows has no such bits. A failure is only
/// logged: the content has arrived.
#[cfg(unix)]
async fn set_local_mode(path: &Path, mode: Option<u32>) {
    use std::os::unix::fs::PermissionsExt;
    let Some(mode) = mode else { return };
    // Never preserve execute bits on downloaded files from remote servers, and never make them
    // writable by others, whatever mode the server reports.
    let mode = (mode & 0o644) | 0o600;
    if let Err(err) = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await {
        log::warn!("Could not set the permissions of {}: {err}", path.display());
    }
}

#[cfg(not(unix))]
async fn set_local_mode(_path: &Path, _mode: Option<u32>) {}

async fn create_download_file(path: &Path) -> Result<tokio::fs::File, OpError> {
    // Exclusive creation is the backstop behind `map_download_names`: fail the whole
    // transfer (whose partial is removed) instead of silently truncating a sibling file.
    tokio::fs::OpenOptions::new().write(true).create_new(true).open(path).await.map_err(|e| download_local_error(&e, path))
}

fn download_local_error(err: &std::io::Error, path: &Path) -> OpError {
    if err.kind() == std::io::ErrorKind::AlreadyExists {
        OpError::new(ErrorKind::Local, format!("Remote names map to the same Windows path; download canceled: {}", path.display()))
    } else {
        OpError::local(err, path)
    }
}

/// Move a finished partial file or folder into place, under a free name if `target` was
/// taken meanwhile.
async fn finish_local(partial: &Path, target: &Path) -> Result<PathBuf, OpError> {
    let (partial, mut target) = (partial.to_path_buf(), target.to_path_buf());
    // Blocking: a scanner holding the new file can make the rename retry for a few seconds,
    // and the download must not be thrown away for that.
    tokio::task::spawn_blocking(move || {
        // Taken by anything, a link that leads nowhere too (`exists` follows links).
        let taken = |path: &Path| path.symlink_metadata().is_ok();
        let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Never over a file: one that appears after a name is picked takes it, and the
        // download picks another.
        let mut tries = 0;
        loop {
            if taken(&target) {
                target = dir.join(unique_name(&name, |n| taken(&dir.join(n))));
            }
            match crate::model::rename_no_replace(&partial, &target) {
                Ok(()) => return Ok(target),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 10 => tries += 1,
                Err(e) => return Err(OpError::local(&e, &target)),
            }
        }
    })
    .await
    .map_err(|e| OpError::new(ErrorKind::Other, e.to_string()))?
}

/// Whether a name from a server's listing names one entry of the folder listed. `.`, `..`,
/// and a name holding `/` or NUL would name another place once joined to the folder's path:
/// a delete or overwrite of it would reach something the user never picked. Such entries are
/// left out of the listing.
pub(crate) fn one_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// What an upload consists of: ("" for the top, relative paths below it), with `None` for
/// folders and the size for files. Folders come before their contents.
pub(crate) type Plan = Vec<(String, Option<u64>)>;

/// What couldn't be read on this computer: the first of it, and how many.
pub(crate) type Unread = Option<(PathBuf, usize)>;

#[cfg(test)]
fn plan_local(local: &Path) -> Result<Plan, OpError> {
    plan_local_checked(local).map(|(plan, _)| plan)
}

/// The [`Plan`] for uploading `local`, and what in it couldn't be read and isn't uploaded,
/// which must not replace what is on the server: that would be lost.
pub(crate) fn plan_local_checked(local: &Path) -> Result<(Plan, Unread), OpError> {
    let meta = std::fs::metadata(local).map_err(|e| OpError::local(&e, local))?;
    if !meta.is_dir() {
        return Ok((vec![(String::new(), Some(meta.len()))], None));
    }
    let mut unread: Unread = None;
    let mut skip = |path: &Path| match &mut unread {
        Some((_, count)) => *count += 1,
        None => unread = Some((path.to_path_buf(), 1)),
    };
    let root_canon = std::fs::canonicalize(local).ok();
    let mut plan = vec![(String::new(), None)];
    let mut queue = vec![String::new()];
    while let Some(rel) = queue.pop() {
        let dir = join_rel(local, &rel);
        let read = match std::fs::read_dir(&dir) {
            Ok(read) => read,
            // Only the folder itself has to be readable: one that isn't is uploaded empty.
            Err(e) if !rel.is_empty() => {
                log::warn!("Not uploading the contents of {}: {e}", dir.display());
                skip(&dir);
                continue;
            }
            Err(e) => return Err(OpError::local(&e, &dir)),
        };
        let mut children: Vec<_> = read
            .filter_map(|child| {
                child
                    .map_err(|e| {
                        log::warn!("Skipping an entry of {}: {e}", dir.display());
                        skip(&dir);
                    })
                    .ok()
            })
            .collect();
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let path = child.path();
            let Ok(name) = child.file_name().into_string() else {
                log::warn!("Skipping {}: its name isn't Unicode, which SFTP needs", path.display());
                skip(&path);
                continue;
            };
            let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            // Windows junctions (mount points) are reported as links here, like symlinks: std
            // counts every reparse tag with the name-surrogate bit, which both have. Other
            // reparse points (OneDrive placeholders, deduplicated files) are real files.
            let is_link = match child.file_type() {
                Ok(kind) => kind.is_symlink(),
                Err(e) => {
                    log::warn!("Skipping {}: {e}", path.display());
                    skip(&path);
                    continue;
                }
            };
            // Symlinks pointing outside the uploaded folder are skipped so an untrusted archive
            // or repo cannot silently upload sensitive local files (e.g. ~/.ssh keys).
            if is_link {
                let inside = root_canon.as_ref().is_some_and(|root| {
                    std::fs::canonicalize(&path).is_ok_and(|target| target.starts_with(root))
                });
                if !inside {
                    log::warn!("Skipping symlink outside upload folder: {}", path.display());
                    continue;
                }
            }
            // Followed when inside the upload root, so an in-tree link to a file uploads the
            // file. A dangling link or an entry that vanished doesn't fail the folder.
            let meta = match std::fs::metadata(&path) {
                Ok(meta) => meta,
                Err(e) => {
                    log::warn!("Skipping {}: {e}", path.display());
                    // Not there (a dangling link, a file deleted meanwhile): nothing is lost.
                    if e.kind() != std::io::ErrorKind::NotFound {
                        skip(&path);
                    }
                    continue;
                }
            };
            // Links to folders are skipped (they can loop), as in `download_dir`.
            if meta.is_dir() && !is_link {
                plan.push((child_rel.clone(), None));
                queue.push(child_rel);
            } else if meta.is_file() {
                plan.push((child_rel, Some(meta.len())));
            }
        }
    }
    Ok((plan, unread))
}

/// Why a folder with entries that couldn't be read doesn't replace the one on the server.
pub(crate) fn unread_error(name: &str, (first, count): &(PathBuf, usize)) -> OpError {
    let more = if *count > 1 { format!(" and {} more", count - 1) } else { String::new() };
    OpError::new(
        ErrorKind::PermissionDenied,
        format!("\"{name}\" wasn't replaced: {}{more} couldn't be read on this computer, and what is on the server would be lost.", first.display()),
    )
}

/// "2.1 KB": sizes as file managers show them (1 KB = 1024 bytes).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    // Compared as shown, so 1,048,500 bytes is "1.0 MB", not "1024 KB".
    let shown = |value: f64| if value < 9.95 { (value * 10.).round() / 10. } else { value.round() };
    while shown(value) >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if value < 9.95 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_into_its_own_folder_is_recognized() {
        assert!(is_within("/srv/app", "/srv/app"));
        assert!(is_within("/srv/app/sub/app", "/srv/app"));
        assert!(is_within("/srv/app/sub", "/srv/app/"));
        assert!(!is_within("/srv/app2", "/srv/app"));
        assert!(!is_within("/srv", "/srv/app"));
        assert!(is_within("/anything", "/"));
    }

    #[test]
    fn id_output_is_parsed() {
        let id = Identity::parse_id("uid=1000(codex) gid=1000(codex) groups=1000(codex),27(sudo),998(docker)\n");
        assert_eq!(id.uid, Some(1000));
        assert_eq!(id.name.as_deref(), Some("codex"));
        assert_eq!(id.groups.iter().map(|(g, _)| *g).collect::<Vec<_>>(), [1000, 27, 998]);
        assert_eq!(id.group_name(27), Some("sudo"));
        // busybox and some systems print no names.
        let id = Identity::parse_id("uid=0 gid=0 groups=0,10");
        assert_eq!(id.uid, Some(0));
        assert_eq!(id.groups.len(), 2);
        assert_eq!(Identity::parse_id("garbage").uid, None);
    }

    fn user() -> Identity {
        Identity::parse_id("uid=1000(codex) gid=1000(codex) groups=1000(codex),27(sudo)")
    }

    #[test]
    fn access_follows_the_class_that_applies() {
        let me = user();
        // Owner: owner bits only.
        let a = access(&me, Some(0o100600), Some(1000), Some(0), false);
        assert_eq!((a.read, a.write, a.exec), (Allowed::Yes, Allowed::Yes, Allowed::No));
        // Group member: group bits.
        let a = access(&me, Some(0o100640), Some(0), Some(27), false);
        assert_eq!((a.read, a.write), (Allowed::Yes, Allowed::No));
        // Others: other bits, even when the group bits would allow it.
        let a = access(&me, Some(0o040770), Some(0), Some(0), true);
        assert_eq!((a.read, a.exec), (Allowed::No, Allowed::No));
        // root may do anything but execute a file without x bits.
        let root = Identity::parse_id("uid=0(root) gid=0(root) groups=0(root)");
        let a = access(&root, Some(0o100600), Some(1000), Some(1000), false);
        assert_eq!((a.read, a.write, a.exec), (Allowed::Yes, Allowed::Yes, Allowed::No));
    }

    #[test]
    fn unknown_permissions_never_lock() {
        assert_eq!(access(&Identity::default(), Some(0o100000), Some(0), Some(0), false), Access::UNKNOWN);
        assert_eq!(access(&user(), None, Some(0), Some(0), false), Access::UNKNOWN);
        assert_eq!(access(&user(), Some(0o100000), None, None, false), Access::UNKNOWN);
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o100000);
        attrs.uid = Some(0);
        attrs.gid = Some(0);
        let entry = Entry::from_attrs("/", "x".into(), &attrs, None, &Identity::default());
        assert!(!entry.locked());
        let entry = Entry::from_attrs("/", "x".into(), &attrs, None, &user());
        assert!(entry.locked());
    }

    #[test]
    fn folders_need_read_and_search() {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o040751);
        attrs.uid = Some(0);
        attrs.gid = Some(0);
        // Others get --x: can pass through, not list.
        let entry = Entry::from_attrs("/srv", "storage".into(), &attrs, None, &user());
        assert!(entry.is_dir());
        assert!(entry.locked());
        assert_eq!(entry.path, "/srv/storage");
        attrs.permissions = Some(0o040755);
        assert!(!Entry::from_attrs("/srv", "storage".into(), &attrs, None, &user()).locked());
    }

    #[test]
    fn symlinks_take_their_targets_kind() {
        let mut link = FileAttributes::empty();
        link.permissions = Some(0o120777);
        let mut target = FileAttributes::empty();
        target.permissions = Some(0o040755);
        target.uid = Some(0);
        target.gid = Some(0);
        let entry = Entry::from_attrs("/", "logs".into(), &link, Some(&target), &user());
        assert!(entry.is_dir() && entry.link && !entry.broken_link);
        assert_eq!(entry.mode_string(), "lrwxrwxrwx");
        let entry = Entry::from_attrs("/", "gone".into(), &link, None, &user());
        assert!(entry.broken_link && !entry.locked());
    }

    #[test]
    fn modes_print_like_ls() {
        assert_eq!(mode_string(0o040755), "drwxr-xr-x");
        assert_eq!(mode_string(0o100644), "-rw-r--r--");
        assert_eq!(mode_string(0o104755), "-rwsr-xr-x");
        assert_eq!(mode_string(0o041777), "drwxrwxrwt");
        assert_eq!(mode_string(0o100600), "-rw-------");
    }

    #[test]
    fn remote_paths() {
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/var/www", "app"), "/var/www/app");
        assert_eq!(parent("/var/www/app").as_deref(), Some("/var/www"));
        assert_eq!(parent("/var").as_deref(), Some("/"));
        assert_eq!(parent("/"), None);
        assert_eq!(file_name("/var/log/"), "log");
        let segs = segments("/var/www");
        assert_eq!(segs, vec![("/".into(), "/".into()), ("var".into(), "/var".into()), ("www".into(), "/var/www".into())]);
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(r"dir\"), r"'dir'\\''");
    }

    /// What `sh` and fish make of a quoted name: the name, whatever it holds.
    #[cfg(unix)]
    #[test]
    fn quoted_names_reach_sh_and_fish_unchanged() {
        let names = ["plain", "it's", r"ends\", r"a\'b", r"\\", "x'; touch pwned; '", "two\nlines", "$HOME `id`"];
        for shell in ["sh", "fish"] {
            if std::process::Command::new(shell).arg("-c").arg("true").output().is_err() {
                continue;
            }
            for name in names {
                let out = std::process::Command::new(shell).arg("-c").arg(format!("printf '%s' {}", shell_quote(name))).output().unwrap();
                assert_eq!(String::from_utf8_lossy(&out.stdout), name, "{shell}: {name:?}");
            }
        }
    }

    #[test]
    fn a_new_case_for_a_name_is_no_conflict_unless_another_item_has_it() {
        assert_eq!(differs_in_case("/a/readme", "/a/README"), Some("/a".into()));
        for (from, to) in [("/a/readme", "/a/readme"), ("/a/readme", "/b/README"), ("/a/readme", "/a/other")] {
            assert_eq!(differs_in_case(from, to), None);
        }
        let own = |names: &[&str]| only_name("/a/readme", "/a/README", names.iter().copied());
        assert!(own(&["x", "readme"]));
        assert!(!own(&["readme", "README"]));
        // A listing without it, as of a hidden file: something else may be there.
        assert!(!own(&["x"]));
    }

    #[test]
    fn what_only_passes_through_keeps_its_name_and_mode() {
        let mut origin = Origin::default();
        origin.note("a_b/run", "a:b/run", Some(0o104755));
        origin.note("plain", "plain", Some(0o100644));
        origin.note("key", "key", Some(0o100600));
        assert_eq!((origin.name("a_b/run"), origin.name("plain")), ("a:b/run", "plain"));
        assert_eq!((origin.mode("a_b/run"), origin.mode("plain"), origin.mode("key")), (Some(0o755), None, Some(0o600)));
    }

    #[test]
    fn unique_names_keep_the_extension() {
        let taken = ["app.conf", "app (1).conf", "logs", ".env"];
        let is_taken = |n: &str| taken.contains(&n);
        assert_eq!(unique_name("new.txt", is_taken), "new.txt");
        assert_eq!(unique_name("app.conf", is_taken), "app (2).conf");
        assert_eq!(unique_name("logs", is_taken), "logs (1)");
        assert_eq!(unique_name(".env", is_taken), ".env (1)");
        assert_eq!(windows_file_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(windows_file_name("trailing. "), "trailing");
    }

    /// Security regression: a remote name can't use bidirectional controls to disguise a
    /// program as a document once downloaded on Windows.
    #[test]
    fn downloaded_names_lose_bidirectional_controls_on_windows() {
        assert_eq!(windows_file_name("invoice\u{202e}fdp.exe"), "invoice_fdp.exe");
        for c in ['\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'] {
            assert_eq!(windows_file_name(&format!("a{c}b.txt")), "a_b.txt", "{:04x}", c as u32);
        }
        // Other scripts, including right-to-left ones, are kept.
        assert_eq!(windows_file_name("\u{5e9}\u{5dc}\u{5d5}\u{5dd}.txt"), "\u{5e9}\u{5dc}\u{5d5}\u{5dd}.txt");
    }

    /// Security regression: uploads and copies only ever create new remote files, so a symlink
    /// planted at an upload's partial name makes the upload fail instead of overwriting
    /// whatever the link points to.
    #[test]
    fn remote_files_are_created_exclusively() {
        assert!(NEW_REMOTE_FILE.contains(OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE));
        assert!(!NEW_REMOTE_FILE.intersects(OpenFlags::TRUNCATE | OpenFlags::APPEND | OpenFlags::READ));
    }

    #[test]
    fn large_files_share_the_connection_two_at_a_time() {
        // Small files take what they are; a large one what it can have in flight, which
        // leaves room for exactly one more.
        assert_eq!(budget_kib(0), 1);
        assert_eq!(budget_kib(10 * 1024), 10);
        let large = budget_kib(1 << 30);
        assert_eq!(large as usize, PIPELINE * REQUEST_KIB);
        assert!(2 * large <= BUDGET_KIB && 3 * large > BUDGET_KIB);
        assert_eq!(depth(""), 0);
        assert_eq!(depth("a/b"), 2);
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(836), "836 B");
        assert_eq!(format_size(2150), "2.1 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_size(300 * 1024 * 1024), "300 MB");
        assert_eq!(format_size(1_048_500), "1.0 MB", "not 1024 KB");
        assert_eq!(format_size(10_200), "10 KB", "not 10.0 KB");
        assert_eq!(format_size(1_047_552), "1023 KB");
    }

    #[tokio::test]
    async fn read_up_to_reads_exact_chunks_without_overreading() {
        let dir = std::env::temp_dir().join(format!("komando-read-up-to-{}", crate::model::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.bin");
        let payload: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &payload).unwrap();
        let mut file = tokio::fs::File::open(&path).await.unwrap();
        let first = read_up_to(&mut file, 4096).await.unwrap();
        let second = read_up_to(&mut file, 4096).await.unwrap();
        let third = read_up_to(&mut file, 4096).await.unwrap();
        let eof = read_up_to(&mut file, 4096).await.unwrap();
        assert_eq!(first, &payload[..4096]);
        assert_eq!(second, &payload[4096..8192]);
        assert_eq!(third, &payload[8192..]);
        assert!(eof.is_empty());
        drop(file);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_device_names_are_made_safe() {
        assert_eq!(windows_file_name("con"), "con_");
        assert_eq!(windows_file_name("aux.log"), "aux_.log");
        assert_eq!(windows_file_name("CON.tar.gz"), "CON_.tar.gz");
        assert_eq!(windows_file_name("Nul."), "Nul_");
        assert_eq!(windows_file_name("com1"), "com1_");
        assert_eq!(windows_file_name("LPT9.txt"), "LPT9_.txt");
        assert_eq!(windows_file_name("com\u{b2}.txt"), "com\u{b2}_.txt");
        assert_eq!(windows_file_name("con .txt"), "con _.txt");
        assert_eq!(windows_file_name("conin$"), "conin$_");
        // Only a whole device name before the first dot is reserved.
        for fine in ["console", "com", "com0", "com10", "lpt", "a.con", "my.aux", ".con", "nulls.txt", "con_"] {
            assert_eq!(windows_file_name(fine), fine);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_names_are_kept_as_the_server_sent_them() {
        for name in ["a:b?.txt", "con", "trailing. ", "back\\slash", "CON.log", "...", ".env"] {
            assert_eq!(local_file_name(name), name);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_hostile_server_cannot_name_its_way_out_of_the_download_folder() {
        for (name, local) in [("..", "_"), (".", "_"), ("", "_"), ("../../.bashrc", ".._.._.bashrc"), ("a/b", "a_b"), ("nul\0l", "nul_l")] {
            assert_eq!(local_file_name(name), local);
        }
        let dirs: Vec<String> = ["", "x", "x/..", "x/../.."].map(String::from).into();
        let files: Vec<(String, u64)> = [("x/../../evil", 1), ("..", 2)].map(|(rel, size)| (rel.to_string(), size)).into();
        let (local_dirs, local_files) = map_download_names(&dirs, &files, true);
        for path in local_dirs.iter().map(|(_, local)| local).chain(local_files.iter().map(|(_, local, _)| local)) {
            assert!(path.split('/').all(|part| !matches!(part, "" | "." | "..")), "{path} leaves the download folder");
        }
    }

    #[cfg(windows)]
    #[test]
    fn folder_downloads_name_colliding_entries_apart() {
        let dirs: Vec<String> = ["", "a:b", "a?b", "Docs", "docs", "a:b/nested", "docs/x"].map(String::from).into();
        let files: Vec<(String, u64)> =
            [("a:b.txt", 1), ("a?b.txt", 2), ("README", 3), ("readme", 4), ("foo.", 5), ("foo", 6), ("docs/con.log", 7), ("Docs/Y", 8)]
                .map(|(rel, size)| (rel.to_string(), size))
                .into();
        let (local_dirs, local_files) = map_download_names(&dirs, &files, true);
        let local_names: Vec<&str> = local_dirs.iter().map(|(_, local)| local.as_str()).collect();
        assert_eq!(local_names, ["Docs", "a_b", "a_b (1)", "docs (1)", "a_b/nested", "docs (1)/x"]);
        let local_of = |rel: &str| local_files.iter().find(|(r, _, _)| r == rel).map(|(_, local, _)| local.as_str()).unwrap();
        assert_eq!(local_of("a:b.txt"), "a_b.txt");
        assert_eq!(local_of("a?b.txt"), "a_b (1).txt");
        assert_eq!(local_of("README"), "README");
        assert_eq!(local_of("readme"), "readme (1)");
        assert_eq!(local_of("foo"), "foo");
        assert_eq!(local_of("foo."), "foo (1)");
        assert_eq!(local_of("docs/con.log"), "docs (1)/con_.log");
        assert_eq!(local_of("Docs/Y"), "Docs/Y");
        // Nothing shares a path, ignoring case.
        let all: Vec<String> = local_dirs.iter().map(|(_, local)| local.clone()).chain(local_files.iter().map(|(_, local, _)| local.clone())).collect();
        let distinct: HashSet<_> = all.iter().map(|path| path.to_uppercase()).collect();
        assert_eq!(distinct.len(), all.len());
        // However the walk happened to list them.
        let (mut dirs, mut files) = (dirs, files);
        dirs.reverse();
        files.reverse();
        assert_eq!(map_download_names(&dirs, &files, true), (local_dirs, local_files));
    }

    #[test]
    fn uploads_use_the_real_local_names() {
        let base = Path::new("base");
        // A download target is made safe; an upload source is looked up as it is.
        assert_eq!(join_rel(base, "con.log/a. "), base.join("con.log").join("a. "));
        assert_eq!(join_rel(base, ""), base);
        assert_eq!(windows_file_name("con.log"), "con_.log");
        // The plan holds the names the local files really have.
        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        std::fs::create_dir_all(dir.join("my docs")).unwrap();
        std::fs::write(dir.join("my docs").join("aux_.txt"), b"xy").unwrap();
        let plan = plan_local(&dir);
        std::fs::remove_dir_all(&dir).ok();
        let rels: Vec<_> = plan.unwrap().into_iter().map(|(rel, _)| rel).collect();
        assert!(rels.contains(&"my docs".to_string()) && rels.contains(&"my docs/aux_.txt".to_string()));
    }

    /// A folder that couldn't be read is uploaded empty, which mustn't replace what the server
    /// has: the plan says what was left out. A link that leads nowhere loses nothing.
    #[cfg(unix)]
    #[test]
    fn only_names_of_one_entry_are_listed() {
        for name in ["a.txt", ".hidden", "..x", "with space", "x\\y"] {
            assert!(super::one_name(name), "{name:?}");
        }
        for name in ["", ".", "..", "../etc", "a/b", "/", "a\0b"] {
            assert!(!super::one_name(name), "{name:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn upload_plans_tell_what_couldnt_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        std::fs::create_dir_all(dir.join("ok")).unwrap();
        std::fs::write(dir.join("ok/a.txt"), b"a").unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("dangling")).unwrap();
        let (_, unread) = plan_local_checked(&dir).unwrap();
        assert_eq!(unread, None);
        std::fs::create_dir_all(dir.join("locked/inside")).unwrap();
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(dir.join("locked")).is_ok();
        let (plan, unread) = plan_local_checked(&dir).unwrap();
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        if readable {
            return; // Run as root: nothing is unreadable.
        }
        assert!(plan.iter().any(|(rel, _)| rel == "locked"));
        assert_eq!(unread, Some((dir.join("locked"), 1)));
        assert!(unread_error("site", unread.as_ref().unwrap()).message.contains("wasn't replaced"));
    }

    #[cfg(unix)]
    #[test]
    fn upload_plans_skip_symlinks_pointing_outside_the_folder() {
        let base = std::env::temp_dir().join(format!("komando-sftp-symlink-{}", crate::model::new_id()));
        let outside = base.join("secret.txt");
        let folder = base.join("upload");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&outside, b"top-secret").unwrap();
        std::fs::write(folder.join("real.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("escape")).unwrap();
        std::os::unix::fs::symlink(folder.join("real.txt"), folder.join("local_link")).unwrap();
        let (plan, unread) = plan_local_checked(&folder).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(unread, None);
        let rels: Vec<_> = plan.into_iter().map(|(rel, _)| rel).collect();
        assert!(!rels.iter().any(|r| r == "escape"), "external symlink must not be uploaded: {rels:?}");
        assert!(rels.iter().any(|r| r == "real.txt"));
        assert!(rels.iter().any(|r| r == "local_link"));
    }

    #[cfg(windows)]
    #[test]
    fn upload_plans_skip_junctions_and_unreadable_entries() {
        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        let (real, junction) = (dir.join("real"), dir.join("junction"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("a.txt"), b"abc").unwrap();
        std::fs::write(dir.join("b.txt"), b"de").unwrap();
        let made = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(&junction).arg(&real).output();
        let linked = made.is_ok_and(|out| out.status.success());
        let plan = plan_local(&dir);
        // The junction's own type, as std reports it: a link, so a loop through it can't happen.
        let reported_as_link = linked && std::fs::read_dir(&dir).unwrap().flatten().any(|e| {
            e.file_name() == "junction" && e.file_type().is_ok_and(|t| t.is_symlink())
        });
        if linked {
            std::fs::remove_dir(&junction).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
        let rels: Vec<_> = plan.unwrap().into_iter().map(|(rel, _)| rel).collect();
        assert_eq!(rels, ["", "b.txt", "real", "real/a.txt"]);
        assert!(!linked || reported_as_link);
    }

    #[tokio::test]
    async fn folder_planning_does_not_wait_for_the_whole_level() {
        let reached = tokio::sync::Notify::new();
        let progress = Progress::default();
        let (mut dirs, files) = tokio::time::timeout(Duration::from_secs(2), walk_download_dirs(&progress, 2, |rel| {
            let reached = &reached;
            async move {
                Ok(match rel.as_str() {
                    "" => vec![("slow".into(), None), ("fast".into(), None)],
                    "slow" => {
                        reached.notified().await;
                        vec![]
                    }
                    "fast" => vec![("fast/nested".into(), None)],
                    "fast/nested" => {
                        reached.notify_one();
                        vec![("fast/nested/file".into(), Some(5))]
                    }
                    _ => unreachable!(),
                })
            }
        })).await.expect("a child starts while its parent's sibling is still listing").unwrap();
        dirs.sort();
        assert_eq!(dirs, ["", "fast", "fast/nested", "slow"]);
        assert_eq!(files, [(String::from("fast/nested/file"), 5)]);
    }

    #[tokio::test]
    async fn folder_download_never_overwrites_a_sibling_file() {
        // The backstop behind `map_download_names`: even a name it missed isn't truncated.
        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let path = join_rel(&dir, "a_b.txt");
        let mut file = create_download_file(&path).await.unwrap();
        file.write_all(b"first file").await.unwrap();
        file.flush().await.unwrap();
        drop(file);
        assert!(create_download_file(&path).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first file");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn downloads_of_one_name_finishing_together_keep_their_own_files() {
        // A download finishing renames its partial file onto the name it reserved. One
        // reserving at that moment must not take the same name (and later replace a file).
        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let jobs = (0..400).map(|id| {
            let dir = dir.clone();
            tokio::spawn(async move {
                let (target, partial, file) = reserve_local(&dir, "same.txt", false).await.unwrap();
                let mut file = file.unwrap();
                file.write_all(id.to_string().as_bytes()).await.unwrap();
                file.flush().await.unwrap();
                drop(file);
                (id, finish_local(&partial, &target).await.unwrap())
            })
        });
        let saved = futures::future::try_join_all(jobs).await.unwrap();
        for (id, path) in &saved {
            assert_eq!(std::fs::read_to_string(path).unwrap(), id.to_string(), "{}", path.display());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Names may be 255 bytes long nearly everywhere: 85 characters of Japanese.
    #[tokio::test]
    async fn the_longest_names_leave_room_for_their_partial() {
        let id = crate::model::new_id();
        let long = "\u{3042}".repeat(85);
        let partial = copy_partial_path(&format!("/srv/{long}"), &id);
        assert!(file_name(&partial).len() <= 255, "{} bytes", file_name(&partial).len());
        assert!(partial.starts_with("/srv/.\u{3042}") && partial.ends_with(&format!(".{id}{PARTIAL_SUFFIX}")), "{partial}");
        assert_eq!(copy_partial_path("/srv/app.conf", "1"), "/srv/.app.conf.1.komando-part");

        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(partial_path(&dir.join("app.conf")), dir.join("app.conf.komando-part"));
        // Alike but for their ends, and downloaded at once.
        let names = [format!("{}one", "x".repeat(250)), format!("{}two", "x".repeat(250))];
        let mut reserved = vec![];
        for name in &names {
            reserved.push(reserve_local(&dir, name, true).await.unwrap());
        }
        assert_ne!(reserved[0].1, reserved[1].1);
        for (name, (target, partial, _)) in names.iter().zip(&reserved) {
            assert_eq!(finish_local(partial, target).await.unwrap(), dir.join(name));
        }
        // One that is being downloaded already still moves on to the next free name.
        let name = "y".repeat(248);
        let (_, first, _) = reserve_local(&dir, &name, true).await.unwrap();
        let (second, _, _) = reserve_local(&dir, &name, true).await.unwrap();
        assert!(first.exists());
        assert_eq!(second, dir.join(format!("{name} (1)")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn folder_download_does_not_merge_directories() {
        let dir = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        // The root has already been reserved, and parents precede their children.
        let dirs = ["", "a_b", "a_b/nested"].map(|rel| (rel.to_string(), rel.to_string()));
        create_download_dirs(&dir, &dirs).await.unwrap();
        assert!(dir.join("a_b/nested").is_dir());
        assert!(create_download_dirs(&dir, &dirs[1..2]).await.is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Komando quits while a copy between servers still writes to its folder here.
    #[test]
    fn what_copies_under_way_have_here_goes_when_komando_quits() {
        let dir = std::env::temp_dir().join(format!("komando-staged-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let guard = TempDirGuard::new(dir.clone());
        let staged = || STAGED.lock().unwrap().contains(&dir);
        assert!(staged());
        let mut writing = std::fs::File::create(dir.join("secret")).unwrap();
        std::io::Write::write_all(&mut writing, b"from a server").unwrap();
        // Not all of them, as quitting does: other tests copy too.
        remove_staged(&Mutex::new(vec![dir.clone(), dir.join("gone")]));
        assert!(!dir.exists());
        drop(writing);
        drop(guard);
        assert!(!staged(), "done with");
    }

    /// A scanner that has a file open without letting others delete it, for a moment.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_partial_folder_held_for_a_moment_is_still_removed() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for staging in [false, true] {
            let dir = std::env::temp_dir().join(format!("komando-held-{}", crate::model::new_id()));
            std::fs::create_dir_all(dir.join("inner")).unwrap();
            std::fs::write(dir.join("inner/file"), b"x").unwrap();
            let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(dir.join("inner/file")).unwrap();
            let scanner = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(held);
            });
            if staging { drop(TempDirGuard::new(dir.clone())) } else { discard_partial_folder(dir.clone()).await }
            scanner.join().unwrap();
            for _ in 0..50 {
                if dir.exists() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            assert!(!dir.exists(), "staging {staging}");
        }
    }

    #[test]
    fn errors_are_worded_for_people() {
        let denied = SftpError::Status(russh_sftp::protocol::Status {
            id: 1,
            status_code: StatusCode::PermissionDenied,
            error_message: "Permission denied".into(),
            language_tag: "en".into(),
        });
        let err = OpError::from(denied).at("/srv/storage/app.log");
        assert_eq!(err.kind, ErrorKind::PermissionDenied);
        assert_eq!(err.message, "Permission denied (EACCES): /srv/storage/app.log");
        assert_eq!(OpError::from(SftpError::Timeout).kind, ErrorKind::Connection);
        assert_eq!(OpError::from_message("cp: cannot open 'x': Permission denied").kind, ErrorKind::PermissionDenied);
    }
    #[test]
    #[ignore]
    fn stress_download_name_collisions() {
        let dir = std::env::temp_dir().join(format!("komando-name-stress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = std::time::Instant::now();
        futures::executor::block_on(spawn(async move {
            let mut jobs = Vec::new();
            for _ in 0..1000 {
                let dir = dir.clone();
                jobs.push(async move { reserve_local(&dir, "shared.log", false).await });
            }
            let paths: Vec<_> = futures::stream::iter(jobs).buffer_unordered(32).try_collect().await.unwrap();
            let mut unique = HashSet::new();
            for (target, partial, file) in paths {
                assert!(unique.insert(target));
                drop(file);
                std::fs::remove_file(partial).unwrap();
            }
            assert_eq!(unique.len(), 1000);
            std::fs::remove_dir(&dir).unwrap();
        })).unwrap();
        eprintln!("1000 colliding download reservations: {:?}", start.elapsed());
    }

    #[test]
    fn concurrent_reservations_preserve_existing_files_and_partials() {
        let dir = std::env::temp_dir().join(format!("komando-reserve-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("shared.log"), b"keep final").unwrap();
        std::fs::write(dir.join("shared (1).log.komando-part"), b"keep partial").unwrap();
        futures::executor::block_on(spawn(async move {
            let jobs = (0..32).map(|i| {
                let dir = dir.clone();
                async move { reserve_local(&dir, "shared.log", i % 2 == 0).await.unwrap() }
            });
            let reservations = futures::future::join_all(jobs).await;
            let mut names = HashSet::new();
            for (target, partial, file) in reservations {
                assert!(names.insert(target.clone()));
                assert_ne!(target, dir.join("shared.log"));
                assert_ne!(target, dir.join("shared (1).log"));
                assert!(partial.exists());
                drop(file);
                if partial.is_dir() { std::fs::remove_dir(partial).unwrap(); }
                else { std::fs::remove_file(partial).unwrap(); }
            }
            assert_eq!(std::fs::read(dir.join("shared.log")).unwrap(), b"keep final");
            assert_eq!(std::fs::read(dir.join("shared (1).log.komando-part")).unwrap(), b"keep partial");
            std::fs::remove_dir_all(&dir).unwrap();
        })).unwrap();
    }

    /// Fuzzed: a hostile server's folder listing, one entry per line ("/" at the end for a
    /// folder). Whatever the names, the download stays inside its folder and never names two
    /// entries alike.
    #[test]
    fn fuzz_download_names() {
        let seed = b"README\nreadme\nfoo.\nfoo\ncon.log\naux/\naux/nul\nsub/\nsub/a\nsub/A\n../escape\n..\n.\n";
        let dictionary: &[&[u8]] = &[b"/", b"\n", b"..", b".", b" ", b"CON", b"com1", b"LPT\xc2\xb9", b"conin$", b":", b"*", b"?", b"<", b"|", b"\\", b"\x00", "\u{130}".as_bytes(), "\u{df}".as_bytes()];
        crate::fuzz::run("download names", &[seed], dictionary, |input| {
            let text = crate::fuzz::text(input);
            let mut dirs = vec![String::new()];
            let mut files = vec![];
            for line in text.lines().take(500) {
                match line.strip_suffix('/') {
                    Some(dir) => dirs.push(dir.to_string()),
                    None => files.push((line.to_string(), 1)),
                }
            }
            let (local_dirs, local_files) = map_download_names(&dirs, &files, true);
            let mut seen = HashSet::new();
            for local in local_dirs.iter().map(|(_, l)| l).chain(local_files.iter().map(|(_, l, _)| l)) {
                for part in local.split('/') {
                    assert!(!matches!(part, "" | "." | ".."), "{local:?} has the part {part:?}");
                    assert_eq!(local_file_name(part), part, "{part:?} of {local:?} isn't a safe name");
                }
                assert!(seen.insert(local.to_uppercase()), "two entries are named {local:?}");
            }
            for name in text.lines().take(50) {
                for safe in [windows_file_name(name), unix_file_name(name)] {
                    assert!(!safe.is_empty() && safe != "." && safe != "..", "{name:?} became {safe:?}");
                    assert!(!safe.contains('/') && !safe.contains('\0'), "{name:?} became {safe:?}");
                }
                let windows = windows_file_name(name);
                assert!(!windows.contains(['<', '>', ':', '"', '\\', '|', '?', '*']) && !windows.chars().any(char::is_control), "{windows:?}");
                assert!(!windows.chars().any(is_bidi_control), "{windows:?}");
                assert!(!windows.ends_with(['.', ' ']), "{name:?} became {windows:?}");
                let stem = windows.split('.').next().unwrap_or_default();
                assert!(!is_device_name(stem), "{name:?} became the device name {windows:?}");
                assert_eq!(windows_file_name(&windows), windows, "not settled: {name:?}");
            }
            let id = Identity::parse_id(&text);
            let _ = id.group_name(0);
        });
    }

    #[test]
    fn clean_absolute_paths_can_pipeline_realpath_stat_and_readdir() {
        for path in ["/", "/srv", "/home/alice/projects", "/var/log/.hidden", "/a/..b/c."] {
            assert!(is_clean_absolute(path), "{path}");
        }
        for path in ["", ".", "..", "relative/path", "~", "/srv/", "/srv//app", "/srv/./app", "/srv/../etc"] {
            assert!(!is_clean_absolute(path), "{path}");
        }
    }
}
