//! Files on a distant server: an in-process SSH server that serves SFTP from memory, on any system,
//! behind a proxy that delays every byte. `files_go_to_a_server_and_back` checks what arrives and how
//! many files are open at once; the ignored benchmark times what waits for round trips:
//!
//! ```sh
//! cargo test --release --test distant_files -- --ignored --nocapture
//! ```
//!
//! `KOMANDO_DISTANT_MS` sets the delay each way (default 50).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use russh::server::{self, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::extensions::{LIMITS, LimitsExtension};
use russh_sftp::protocol::{
    Attrs, Data, ExtendedReply, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, Status as SftpStatus, StatusCode, Version,
};

use komando::session::{EventProxy, GridSize, InputSink, Prompt, SessionEvent, Status, new_term};
use komando::sftp::{Progress, Remote, ServerOp};

#[path = "support/delay_proxy.rs"]
mod delay_proxy;
#[path = "support/ssh_server.rs"]
mod ssh_server;

#[derive(Clone, PartialEq, Debug)]
enum Node {
    Dir,
    File(Vec<u8>),
    /// To a file or folder, by its full path.
    Link(String),
}

type Tree = BTreeMap<String, Node>;

/// The server's files, and the most it had open at once.
#[derive(Default)]
struct Disk {
    tree: Mutex<Tree>,
    open: AtomicUsize,
    most_open: AtomicUsize,
    /// How long it works on making a file. What else is asked for on that channel waits.
    create_takes: Mutex<Duration>,
    /// It has a shell, which finds none of the files SFTP shows.
    shell: std::sync::atomic::AtomicBool,
    /// Every command and folder asked for, in order.
    asked: Mutex<Vec<String>>,
}

#[derive(Clone)]
struct Server {
    disk: Arc<Disk>,
    /// How many files it says it can have open, as OpenSSH does.
    handles: u64,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
}

impl server::Server for Server {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        self.clone()
    }
}

impl server::Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.channels.lock().unwrap().insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, _: &str, session: &mut Session) -> Result<(), Self::Error> {
        let channel = self.channels.lock().unwrap().remove(&id).expect("just opened");
        session.channel_success(id)?;
        let sftp = Sftp { disk: self.disk.clone(), handles: self.handles, open: HashMap::new(), last: 0 };
        russh_sftp::server::run(channel.into_stream(), sftp).await;
        Ok(())
    }

    /// It runs no commands, or as a NAS does: with other paths than SFTP has.
    async fn exec_request(&mut self, id: ChannelId, command: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        self.disk.asked.lock().unwrap().push(String::from_utf8_lossy(command).into_owned());
        if self.disk.shell.load(Ordering::SeqCst) {
            session.channel_success(id)?;
            let status = if command.starts_with(b"printf") {
                session.data(id, &b"a$HOME!b'c"[..])?;
                0
            } else {
                session.extended_data(id, 1, &b"cp: cannot stat: No such file or directory\n"[..])?;
                1
            };
            session.exit_status_request(id, status)?;
            session.close(id)?;
            self.channels.lock().unwrap().remove(&id);
            return Ok(());
        }
        session.channel_failure(id)?;
        let channel = self.channels.lock().unwrap().remove(&id);
        if let Some(channel) = channel {
            let _ = channel.close().await;
        }
        Ok(())
    }
}

enum Open {
    File(String),
    Folder(Vec<File>),
}

struct Sftp {
    disk: Arc<Disk>,
    handles: u64,
    open: HashMap<Vec<u8>, Open>,
    last: usize,
}

fn attrs(node: &Node) -> FileAttributes {
    let (mode, size) = match node {
        Node::Dir => (0o040755, 0),
        Node::File(data) => (0o100644, data.len()),
        Node::Link(_) => (0o120777, 0),
    };
    FileAttributes { size: Some(size as u64), permissions: Some(mode), ..FileAttributes::empty() }
}

fn ok(id: u32) -> SftpStatus {
    SftpStatus { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() }
}

impl Sftp {
    fn opened(&mut self, id: u32, open: Open) -> Handle {
        self.last += 1;
        let name = format!("handle {}", self.last);
        self.open.insert(name.clone().into_bytes(), open);
        self.disk.most_open.fetch_max(self.disk.open.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        Handle { id, handle: name.into() }
    }

    fn file(&self, handle: &SftpHandle) -> Result<String, StatusCode> {
        match self.open.get(handle.as_bytes()) {
            Some(Open::File(path)) => Ok(path.clone()),
            _ => Err(StatusCode::Failure),
        }
    }

    fn node(&self, path: &str) -> Result<Node, StatusCode> {
        self.disk.tree.lock().unwrap().get(path).cloned().ok_or(StatusCode::NoSuchFile)
    }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let mut version = Version::new();
        version.extensions.insert(LIMITS.into(), "1".into());
        Ok(version)
    }

    async fn extended(&mut self, id: u32, request: String, _: Vec<u8>) -> Result<Packet, StatusCode> {
        if request != LIMITS {
            return Err(StatusCode::OpUnsupported);
        }
        let len = 255 * 1024;
        let limits = LimitsExtension { max_packet_len: 256 * 1024, max_read_len: len, max_write_len: len, max_open_handles: self.handles };
        let mut data = vec![];
        for limit in [limits.max_packet_len, limits.max_read_len, limits.max_write_len, limits.max_open_handles] {
            data.extend(limit.to_be_bytes());
        }
        Ok(Packet::ExtendedReply(ExtendedReply { id, data }))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let path = if path == "." { "/home".into() } else { path };
        self.node(&path)?;
        Ok(Name { id, files: vec![File::dummy(path)] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let node = match self.node(&path)? {
            Node::Link(to) => self.node(&to)?,
            node => node,
        };
        Ok(Attrs { id, attrs: attrs(&node) })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: attrs(&self.node(&path)?) })
    }

    async fn open(&mut self, id: u32, path: String, flags: OpenFlags, _: FileAttributes) -> Result<Handle, StatusCode> {
        if flags.contains(OpenFlags::CREATE) {
            let delay = *self.disk.create_takes.lock().unwrap();
            tokio::time::sleep(delay).await;
            self.node(path.rsplit_once('/').unwrap().0)?;
            self.disk.tree.lock().unwrap().insert(path.clone(), Node::File(vec![]));
        } else {
            self.node(&path)?;
        }
        Ok(self.opened(id, Open::File(path)))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let path = self.file(&handle)?;
        let tree = self.disk.tree.lock().unwrap();
        let Some(Node::File(data)) = tree.get(&path) else { return Err(StatusCode::Failure) };
        let (from, to) = ((offset as usize).min(data.len()), (offset as usize + len as usize).min(data.len()));
        if from == to { Err(StatusCode::Eof) } else { Ok(Data { id, data: data[from..to].to_vec() }) }
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<SftpStatus, StatusCode> {
        let path = self.file(&handle)?;
        let mut tree = self.disk.tree.lock().unwrap();
        let Some(Node::File(file)) = tree.get_mut(&path) else { return Err(StatusCode::Failure) };
        let end = offset as usize + data.len();
        file.resize(file.len().max(end), 0);
        file[offset as usize..end].copy_from_slice(&data);
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<SftpStatus, StatusCode> {
        self.open.remove(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        self.disk.open.fetch_sub(1, Ordering::SeqCst);
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        self.node(&path)?;
        self.disk.asked.lock().unwrap().push(format!("list {path}"));
        let prefix = format!("{path}/");
        let tree = self.disk.tree.lock().unwrap();
        let inside = tree.range(prefix.clone()..).take_while(|(path, _)| path.starts_with(&prefix));
        let files = inside
            .filter(|(path, _)| !path[prefix.len()..].contains('/'))
            .map(|(path, node)| File::new(path[prefix.len()..].to_string(), attrs(node)))
            .collect();
        drop(tree);
        Ok(self.opened(id, Open::Folder(files)))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let Some(Open::Folder(files)) = self.open.get_mut(handle.as_bytes()) else { return Err(StatusCode::Failure) };
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files: files.drain(..files.len().min(100)).collect() })
    }

    async fn mkdir(&mut self, id: u32, path: String, _: FileAttributes) -> Result<SftpStatus, StatusCode> {
        self.disk.tree.lock().unwrap().insert(path, Node::Dir);
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, path: String) -> Result<SftpStatus, StatusCode> {
        self.disk.tree.lock().unwrap().remove(&path).map(|_| ok(id)).ok_or(StatusCode::NoSuchFile)
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<SftpStatus, StatusCode> {
        let mut tree = self.disk.tree.lock().unwrap();
        let prefix = format!("{path}/");
        if tree.range(prefix.clone()..).next().is_some_and(|(path, _)| path.starts_with(&prefix)) {
            return Err(StatusCode::Failure);
        }
        tree.remove(&path).map(|_| ok(id)).ok_or(StatusCode::NoSuchFile)
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<SftpStatus, StatusCode> {
        let mut tree = self.disk.tree.lock().unwrap();
        if tree.contains_key(&to) {
            return Err(StatusCode::Failure);
        }
        let node = tree.remove(&from).ok_or(StatusCode::NoSuchFile)?;
        let prefix = format!("{from}/");
        let inside: Vec<String> = tree.range(prefix.clone()..).map(|(path, _)| path.clone()).take_while(|path| path.starts_with(&prefix)).collect();
        for path in inside {
            let node = tree.remove(&path).unwrap();
            tree.insert(format!("{to}/{}", &path[prefix.len()..]), node);
        }
        tree.insert(to, node);
        Ok(ok(id))
    }
}

/// A Files Session on a server of its own, `one_way` away.
struct Rig {
    disk: Arc<Disk>,
    sink: InputSink,
    local: PathBuf,
    client: tokio::runtime::Runtime,
    _server: tokio::runtime::Runtime,
}

impl Rig {
    fn new(name: &str, one_way: Duration, handles: u64, tree: Tree) -> Rig {
        let disk = Arc::new(Disk { tree: Mutex::new(tree), ..Disk::default() });
        disk.tree.lock().unwrap().insert("/home".into(), Node::Dir);
        // Room for all a client may send, so neither side ever waits for the other to take one.
        let config = server::Config { channel_buffer_size: 10_000, ..ssh_server::benchmark_config() };
        let (port, server) = ssh_server::start(Server { disk: disk.clone(), handles, channels: Arc::default() }, config, 2);
        let port = if one_way.is_zero() { port } else { delay_proxy::DelayProxy::start(port, one_way, None).port };
        let local = std::env::temp_dir().join(format!("komando-distant-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(&local).unwrap();
        let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
        let (tx, mut events) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let hop = komando::session::ssh::Hop {
            name: "far".into(),
            address: "127.0.0.1".into(),
            port,
            user: Some("alice".into()),
            secret: Some(komando::vault::Secret::Password { password: "secret".into() }),
        };
        let target = komando::session::ssh::Target { hops: vec![hop], known_hosts: local.join("known_hosts"), files_only: true, ..Default::default() };
        let sink = komando::session::ssh::spawn(target, size, new_term(size, 100, proxy.clone()), proxy);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "timed out connecting");
            match events.try_recv() {
                Ok(SessionEvent::Prompt(Prompt::HostKey { reply, .. })) => drop(reply.send(true)),
                Ok(SessionEvent::Status(Status::Connected)) => break,
                Ok(SessionEvent::Status(Status::Disconnected(reason))) => panic!("ended before connecting: {reason}"),
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        Rig { disk, sink, local, client: ssh_server::runtime(2), _server: server }
    }

    fn open(&self) -> Remote {
        futures::executor::block_on(self.sink.open_sftp().unwrap()).unwrap().unwrap()
    }

    /// `work`, which ends within two minutes.
    fn run<T>(&self, work: impl Future<Output = T>) -> T {
        self.client.block_on(async { tokio::time::timeout(Duration::from_secs(120), work).await }).expect("in time")
    }

    fn most_open(&self) -> usize {
        self.disk.most_open.swap(0, Ordering::SeqCst)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.sink.close();
        let _ = std::fs::remove_dir_all(&self.local);
    }
}

/// A folder here with `count` small files, a third of them in a folder inside it.
fn small_files(dir: &std::path::Path, count: usize) {
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    for i in 0..count {
        let name = if i % 3 == 0 { format!("inner/file {i}") } else { format!("file {i}") };
        std::fs::write(dir.join(name), vec![i as u8; 500 + i % 3000]).unwrap();
    }
}

fn read(dir: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.strip_prefix(dir).unwrap().display().to_string(), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

#[test]
fn files_go_to_a_server_and_back() {
    // What OpenSSH says for a process allowed 1,024 files, a server that allows few, and one
    // that doesn't say.
    for (handles, most) in [(1019, 130), (100, 34), (0, 34)] {
        let rig = Rig::new(&format!("check-{handles}"), Duration::from_millis(2), handles, Tree::new());
        let (up, down) = (rig.local.join("up"), rig.local.join("down"));
        small_files(&up, 400);
        let remote = rig.open();
        rig.run(remote.upload(&up, "/home", "up", false, &Progress::default())).unwrap();
        let uploading = rig.most_open();
        let got = rig.run(remote.download("/home/up", &down, &Progress::default())).unwrap();
        let downloading = rig.most_open();
        assert_eq!(read(&got), read(&up));
        assert!((8..=most).contains(&uploading) && (8..=most).contains(&downloading), "{uploading} and {downloading} open of {handles}");
        assert_eq!(rig.disk.open.load(Ordering::SeqCst), 0);

        let items: Vec<(String, Option<String>)> = (0..400).filter(|i| i % 3 != 0).map(|i| (format!("/home/up/file {i}"), None)).collect();
        rig.run(remote.run_on_server(ServerOp::Delete, &items, false, &Progress::default(), &Mutex::default())).unwrap();
        let left = rig.disk.tree.lock().unwrap().keys().filter(|path| path.starts_with("/home/up/file")).count();
        assert_eq!(left, 0);
    }
}

/// Stopped at any moment, a transfer or a listing leaves no file open on the server and no partial
/// on either side, also where the answer to something it asked for was still on its way.
#[test]
fn what_is_canceled_leaves_nothing_open_or_behind() {
    let mut tree = Tree::from([("/home/many".into(), Node::Dir)]);
    for i in 0..300 {
        tree.insert(format!("/home/many/{i:04}"), Node::File(vec![1; 5000]));
    }
    let rig = Rig::new("cancel", Duration::from_millis(15), 1019, tree);
    let (up, down) = (rig.local.join("up"), rig.local.join("down"));
    small_files(&up, 300);
    std::fs::create_dir_all(&down).unwrap();
    let remote = Arc::new(rig.open());
    // The channel transfers use is open from here on.
    rig.run(remote.download("/home/many/0000", &rig.local, &Progress::default())).unwrap();
    for after in (20..260).step_by(12).map(Duration::from_millis) {
        for uploads in [true, false] {
            let progress = Progress::default();
            rig.run(async {
                let transfer = async {
                    if uploads {
                        remote.upload(&up, "/home", "up", false, &progress).await.map(drop)
                    } else {
                        remote.download("/home/many", &down, &progress).await.map(drop)
                    }
                };
                let cancel = async {
                    tokio::time::sleep(after).await;
                    progress.cancel();
                };
                let err = tokio::join!(transfer, cancel).0.expect_err("canceled before its end");
                assert_eq!(err.kind, komando::sftp::ErrorKind::Canceled, "{err}");
            });
        }
        // A listing stopped before its end.
        rig.run(async {
            let listing = tokio::spawn({
                let remote = remote.clone();
                async move { remote.list("/home/many").await }
            });
            tokio::time::sleep(after / 4).await;
            listing.abort();
        });
        let settled = Instant::now() + Duration::from_secs(5);
        while rig.disk.open.load(Ordering::SeqCst) > 0 && Instant::now() < settled {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(rig.disk.open.load(Ordering::SeqCst), 0, "left open when stopped after {after:?}");
        let partials: Vec<String> = rig.disk.tree.lock().unwrap().keys().filter(|path| path.contains(".komando-part")).cloned().collect();
        assert!(partials.is_empty(), "left on the server when stopped after {after:?}: {partials:?}");
        assert!(std::fs::read_dir(&down).unwrap().next().is_none(), "left here when stopped after {after:?}");
    }
}

/// What a server sees may be recorded: connecting runs nothing, opening a folder lists that one
/// alone, and `id` runs once, not with every folder or connection.
#[test]
fn only_what_the_user_opens_is_asked_of_the_server() {
    let tree = ["/home/a", "/home/a/inner", "/home/b"].map(|path| (path.to_string(), Node::Dir));
    let rig = Rig::new("asked", Duration::ZERO, 1019, Tree::from(tree));
    let asked = || std::mem::take(&mut *rig.disk.asked.lock().unwrap());
    let remote = rig.open();
    assert_eq!(asked(), [""; 0]);
    assert_eq!(rig.run(remote.list("/home")).unwrap().entries.len(), 2);
    let mut first = asked();
    first.sort();
    assert_eq!(first, ["id", "list /home"]);
    rig.run(remote.list("/home/a")).unwrap();
    assert_eq!(asked(), ["list /home/a"]);
    // The same server over another channel, as after a reconnect.
    rig.run(rig.open().list("/home")).unwrap();
    assert_eq!(asked(), ["list /home"]);
}

/// A server whose SFTP starts in a list of shared folders, which its shell knows by other paths.
#[test]
fn copies_work_where_the_shell_has_other_paths_than_sftp() {
    let file = Node::File(b"data".to_vec());
    let tree = Tree::from([("/home/a".into(), Node::Dir), ("/home/a/b".into(), Node::Dir), ("/home/a/b/file".into(), file.clone())]);
    let rig = Rig::new("nas", Duration::ZERO, 1019, tree);
    rig.disk.shell.store(true, Ordering::SeqCst);
    let remote = rig.open();
    rig.run(remote.copy("/home/a", "/home/copy", false)).unwrap();
    rig.run(remote.copy("/home/a/b/file", "/home/one", false)).unwrap();
    assert_eq!(rig.run(remote.copy("/home/absent", "/home/two", false)).unwrap_err().kind, komando::sftp::ErrorKind::NotFound);
    let tree = rig.disk.tree.lock().unwrap();
    assert_eq!((tree.get("/home/copy/b/file"), tree.get("/home/one")), (Some(&file), Some(&file)));
    assert!(tree.keys().all(|path| !path.contains(".komando-part")));
}

/// Files asked for just before a folder upload was canceled, which a server slow at making them only
/// gets to afterwards, don't come into the partial folder while it is removed.
#[test]
fn a_canceled_upload_to_a_busy_server_leaves_no_partial_folder() {
    let rig = Rig::new("busy", Duration::from_millis(10), 1019, Tree::new());
    let up = rig.local.join("up");
    small_files(&up, 400);
    let remote = rig.open();
    rig.run(remote.upload(&up, "/home", "first", false, &Progress::default())).unwrap();
    *rig.disk.create_takes.lock().unwrap() = Duration::from_millis(5);
    for after in (150..400).step_by(50).map(Duration::from_millis) {
        let progress = Progress::default();
        rig.run(async {
            let cancel = async {
                tokio::time::sleep(after).await;
                progress.cancel();
            };
            let (uploaded, ()) = tokio::join!(remote.upload(&up, "/home", "second", false, &progress), cancel);
            assert_eq!(uploaded.unwrap_err().kind, komando::sftp::ErrorKind::Canceled);
        });
        std::thread::sleep(Duration::from_secs(2));
        let partials = rig.disk.tree.lock().unwrap().keys().filter(|path| path.contains(".komando-part")).count();
        assert_eq!(partials, 0, "left on the server when stopped after {after:?}");
    }
}

#[test]
#[ignore = "benchmark"]
fn what_a_distant_server_waits_for() {
    let one_way = Duration::from_millis(std::env::var("KOMANDO_DISTANT_MS").ok().and_then(|ms| ms.parse().ok()).unwrap_or(50));
    let mut tree = Tree::from([("/home/links".into(), Node::Dir), ("/home/many".into(), Node::Dir), ("/home/one".into(), Node::File(vec![7; 20_000]))]);
    for i in 0..3000 {
        tree.insert(format!("/home/links/{i:04}"), Node::Link("/home/one".into()));
    }
    for i in 0..2000 {
        tree.insert(format!("/home/many/{i:04}"), Node::File(vec![1; 100]));
    }
    let rig = Rig::new("bench", one_way, 1019, tree);
    let time = |what: &str, start: Instant| eprintln!("[{one_way:?} each way] {what}: {:.2} s", start.elapsed().as_secs_f64());

    let start = Instant::now();
    let remote = rig.open();
    rig.run(remote.list("/home")).unwrap();
    time("open Files and list a folder", start);
    let start = Instant::now();
    rig.run(remote.download("/home/one", &rig.local, &Progress::default())).unwrap();
    time("first download of a file", start);
    let start = Instant::now();
    assert_eq!(rig.run(remote.list("/home/links")).unwrap().entries.len(), 3000);
    time("list 3,000 links", start);
    let up = rig.local.join("up");
    small_files(&up, 1000);
    let start = Instant::now();
    rig.run(remote.upload(&up, "/home", "up", false, &Progress::default())).unwrap();
    time("upload a folder of 1,000 small files", start);
    let start = Instant::now();
    rig.run(remote.download("/home/up", &rig.local.join("down"), &Progress::default())).unwrap();
    time("download it", start);
    let items = |to: Option<&str>, from: &str| -> Vec<(String, Option<String>)> {
        (0..2000).map(|i| (format!("{from}/{i:04}"), to.map(|to| format!("{to}/m{i:04}")))).collect()
    };
    let start = Instant::now();
    rig.run(remote.run_on_server(ServerOp::Move, &items(Some("/home"), "/home/many"), false, &Progress::default(), &Mutex::default())).unwrap();
    time("move 2,000 selected files", start);
    let start = Instant::now();
    let items: Vec<_> = (0..2000).map(|i| (format!("/home/m{i:04}"), None)).collect();
    rig.run(remote.run_on_server(ServerOp::Delete, &items, false, &Progress::default(), &Mutex::default())).unwrap();
    time("delete 2,000 selected files", start);
}
