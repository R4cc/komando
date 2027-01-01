//! Listing, copying, moving and deleting many files on a server, against an in-process SSH server
//! that serves a real folder on this computer and notes what it was asked for. What comes out is
//! compared with the same done plainly, one item after another.
#![cfg(unix)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{ErrorKind as IoErrorKind, Write as _};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use russh::server::{self, Msg, Session};
use russh::{Channel, ChannelId, ChannelOpenFailure};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, StatusCode};

use komando::session::{EventProxy, GridSize, InputSink, Prompt, SessionEvent, Status, new_term};
use komando::sftp::{ErrorKind, Progress, Remote, ServerOp};

#[path = "support/ssh_server.rs"]
mod ssh_server;

/// How the server differs from one that does everything.
#[derive(Clone, Copy)]
struct Rules {
    /// Items one answer to a listing holds.
    batch: usize,
    /// Bytes one answer to a read holds.
    read: usize,
    /// Commands it runs next to each other; it refuses more. None: it is for SFTP only.
    commands: usize,
}

/// What the server was asked for.
#[derive(Default)]
struct Seen {
    commands: AtomicUsize,
    commands_at_once: AtomicUsize,
    open_at_once: AtomicUsize,
    /// Handles still open.
    open: AtomicUsize,
}

#[derive(Clone)]
struct Files {
    rules: Rules,
    seen: Arc<Seen>,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    running: Arc<AtomicUsize>,
}

impl server::Server for Files {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        self.clone()
    }
}

impl server::Handler for Files {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        // Those opened for a command that hasn't come yet count too.
        let sessions = self.running.load(Ordering::SeqCst) + self.channels.lock().unwrap().len();
        if self.rules.commands > 0 && sessions >= self.rules.commands {
            reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        }
        self.channels.lock().unwrap().insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, _: &str, session: &mut Session) -> Result<(), Self::Error> {
        let channel = self.channels.lock().unwrap().remove(&id).expect("just opened");
        session.channel_success(id)?;
        let disk = Disk { rules: self.rules, seen: self.seen.clone(), open: HashMap::new(), last: 0 };
        russh_sftp::server::run(channel.into_stream(), disk).await;
        Ok(())
    }

    async fn exec_request(&mut self, id: ChannelId, command: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let channel = self.channels.lock().unwrap().remove(&id).expect("just opened");
        if self.rules.commands == 0 {
            session.channel_failure(id)?;
            session.close(id)?;
            return Ok(());
        }
        session.channel_success(id)?;
        self.seen.commands.fetch_add(1, Ordering::SeqCst);
        self.seen.commands_at_once.fetch_max(self.running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        let (command, running) = (String::from_utf8(command.to_vec()).unwrap(), self.running.clone());
        tokio::spawn(async move {
            let run = move || std::process::Command::new("sh").arg("-c").arg(command).output().unwrap();
            let out = tokio::task::spawn_blocking(run).await.unwrap();
            // Long enough that commands sent together do run together.
            tokio::time::sleep(Duration::from_millis(5)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            let _ = channel.data(&out.stdout[..]).await;
            let _ = channel.extended_data(1, &out.stderr[..]).await;
            let _ = channel.exit_status(out.status.code().unwrap_or(255) as u32).await;
            let _ = channel.eof().await;
            let _ = channel.close().await;
        });
        Ok(())
    }
}

/// SFTP on this computer's files. It refuses to read or remove whatever is named "refused", and a
/// file named "growing" grows as it is opened to be read.
struct Disk {
    rules: Rules,
    seen: Arc<Seen>,
    open: HashMap<Vec<u8>, Open>,
    last: usize,
}

enum Open {
    File(std::fs::File),
    Folder(Vec<File>),
}

fn code(err: std::io::Error) -> StatusCode {
    match err.kind() {
        IoErrorKind::NotFound => StatusCode::NoSuchFile,
        IoErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn allowed(path: &str) -> Result<(), StatusCode> {
    if path.ends_with("/refused") { Err(StatusCode::PermissionDenied) } else { Ok(()) }
}

fn attrs(meta: &std::fs::Metadata) -> FileAttributes {
    FileAttributes { size: Some(meta.len()), permissions: Some(meta.mode()), ..FileAttributes::empty() }
}

fn ok(id: u32) -> russh_sftp::protocol::Status {
    russh_sftp::protocol::Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() }
}

impl Disk {
    fn opened(&mut self, id: u32, open: Open) -> Handle {
        self.last += 1;
        let name = format!("handle {}", self.last);
        self.open.insert(name.clone().into_bytes(), open);
        self.seen.open_at_once.fetch_max(self.seen.open.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        Handle { id, handle: name.into() }
    }

    fn file(&self, handle: &SftpHandle) -> Result<&std::fs::File, StatusCode> {
        match self.open.get(handle.as_bytes()) {
            Some(Open::File(file)) => Ok(file),
            _ => Err(StatusCode::Failure),
        }
    }
}

impl russh_sftp::server::Handler for Disk {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let path = std::fs::canonicalize(path).map_err(code)?;
        Ok(Name { id, files: vec![File::dummy(path.to_str().unwrap())] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: attrs(&std::fs::metadata(path).map_err(code)?) })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: attrs(&std::fs::symlink_metadata(path).map_err(code)?) })
    }

    async fn setstat(&mut self, id: u32, path: String, attrs: FileAttributes) -> Result<russh_sftp::protocol::Status, StatusCode> {
        let mode = attrs.permissions.ok_or(StatusCode::OpUnsupported)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(code)?;
        Ok(ok(id))
    }

    async fn fsetstat(&mut self, id: u32, handle: SftpHandle, attrs: FileAttributes) -> Result<russh_sftp::protocol::Status, StatusCode> {
        let mode = attrs.permissions.ok_or(StatusCode::OpUnsupported)?;
        self.file(&handle)?.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(code)?;
        Ok(ok(id))
    }

    async fn open(&mut self, id: u32, path: String, flags: OpenFlags, _: FileAttributes) -> Result<Handle, StatusCode> {
        allowed(&path)?;
        if path.ends_with("/growing") && flags.contains(OpenFlags::READ) {
            let mut file = std::fs::OpenOptions::new().append(true).open(&path).map_err(code)?;
            file.write_all(&bytes(700_000, 5)).map_err(code)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(flags.contains(OpenFlags::READ)).write(flags.contains(OpenFlags::WRITE)).mode(0o644);
        options.create_new(flags.contains(OpenFlags::CREATE | OpenFlags::EXCLUDE));
        let file = options.open(path).map_err(code)?;
        Ok(self.opened(id, Open::File(file)))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let mut data = vec![0; (len as usize).min(self.rules.read)];
        let n = self.file(&handle)?.read_at(&mut data, offset).map_err(code)?;
        data.truncate(n);
        if n == 0 { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<russh_sftp::protocol::Status, StatusCode> {
        self.file(&handle)?.write_all_at(&data, offset).map_err(code)?;
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        allowed(&path)?;
        let mut files = vec![File::dummy("."), File::dummy("..")];
        for entry in std::fs::read_dir(path).map_err(code)? {
            let entry = entry.map_err(code)?;
            files.push(File::new(entry.file_name().into_string().unwrap(), attrs(&entry.metadata().map_err(code)?)));
        }
        Ok(self.opened(id, Open::Folder(files)))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let Some(Open::Folder(files)) = self.open.get_mut(handle.as_bytes()) else { return Err(StatusCode::Failure) };
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files: files.drain(..files.len().min(self.rules.batch)).collect() })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<russh_sftp::protocol::Status, StatusCode> {
        self.open.remove(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        self.seen.open.fetch_sub(1, Ordering::SeqCst);
        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: String, _: FileAttributes) -> Result<russh_sftp::protocol::Status, StatusCode> {
        std::fs::create_dir(path).map_err(code)?;
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Status, StatusCode> {
        allowed(&path)?;
        std::fs::remove_file(path).map_err(code)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Status, StatusCode> {
        std::fs::remove_dir(path).map_err(code)?;
        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<russh_sftp::protocol::Status, StatusCode> {
        allowed(&from)?;
        if std::fs::symlink_metadata(&to).is_ok() {
            return Err(StatusCode::Failure);
        }
        std::fs::rename(from, to).map_err(code)?;
        Ok(ok(id))
    }
}

/// A folder of this test's own on a server of its own, and SFTP to it.
struct Rig {
    dir: PathBuf,
    remote: Remote,
    seen: Arc<Seen>,
    sink: InputSink,
    /// What `run` runs on: SFTP starts its second channel there, so it lasts as long as `remote`.
    client: tokio::runtime::Runtime,
    _server: tokio::runtime::Runtime,
}

impl Rig {
    fn new(name: &str, rules: Rules) -> Rig {
        let seen = Arc::<Seen>::default();
        let files = Files { rules, seen: seen.clone(), channels: Arc::default(), running: Arc::default() };
        // The server's connection hands requests to its SFTP side, which hands back replies. Room for
        // all a client may send, so neither ever waits for the other to take one.
        let config = server::Config { channel_buffer_size: 10_000, ..ssh_server::benchmark_config() };
        let (port, server) = ssh_server::start(files, config, 2);
        let dir = std::env::temp_dir().join(format!("komando-on-server-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
        let (tx, mut events) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let hop = komando::session::ssh::Hop {
            name: "files".into(),
            address: "127.0.0.1".into(),
            port,
            user: Some("alice".into()),
            secret: Some(komando::vault::Secret::Password { password: "secret".into() }),
        };
        let known_hosts = dir.join("known_hosts");
        let target = komando::session::ssh::Target { hops: vec![hop], known_hosts, files_only: true, ..Default::default() };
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
        let remote = futures::executor::block_on(sink.open_sftp().unwrap()).unwrap().unwrap();
        Rig { dir, remote, seen, sink, client: ssh_server::runtime(1), _server: server }
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_string()
    }

    /// `work`, which ends within a minute.
    fn run<T>(&self, work: impl Future<Output = T>) -> T {
        self.client.block_on(async { tokio::time::timeout(Duration::from_secs(60), work).await }).expect("in time")
    }

    /// Every file and folder opened on the server was closed again (the last ones may be on their way).
    fn assert_all_closed(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.seen.open.load(Ordering::SeqCst) > 0 {
            assert!(Instant::now() < deadline, "left open on the server");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.sink.close();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn bytes(len: usize, seed: usize) -> Vec<u8> {
    (0..len).map(|i| (i.wrapping_mul(31) ^ (i >> 8) ^ seed) as u8).collect()
}

/// A folder with what a copy or delete must take care with.
fn grow(dir: &Path) {
    let sizes = [0, 1, 4096, 128 * 1024 - 1, 128 * 1024, 255 * 1024, 255 * 1024 + 1, 3_000_000];
    for (i, sub) in ["", "a", "a/b", "a/b/c", "empty", "z 'quoted' $x"].into_iter().enumerate() {
        let sub = dir.join(sub);
        std::fs::create_dir_all(&sub).unwrap();
        if !sub.ends_with("empty") {
            for (j, len) in sizes.into_iter().enumerate().skip(if i == 0 { 0 } else { i }) {
                std::fs::write(sub.join(format!("file {j}")), bytes(len, i + j)).unwrap();
            }
            for j in 0..60 {
                std::fs::write(sub.join(format!("small{j}")), bytes(j, j)).unwrap();
            }
        }
    }
    std::fs::set_permissions(dir.join("small1"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(dir.join("a/file 7"), std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink("a/file 7", dir.join("link to a file")).unwrap();
    symlink("..", dir.join("a/link to a folder")).unwrap();
    symlink("gone", dir.join("a/link to nothing")).unwrap();
}

/// What is in `dir`, by path: folders, and files with their bits and contents. With `follow`, a
/// link to a file counts as that file and other links are left out, as in a copy without a shell.
fn tree(dir: &Path, follow: bool) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(dir).unwrap().to_path_buf();
            let mut meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_symlink() {
                if !follow {
                    found.insert(rel, (meta.mode(), std::fs::read_link(&path).unwrap().to_str().unwrap().into()));
                    continue;
                }
                match std::fs::metadata(&path) {
                    Ok(target) if target.is_file() => meta = target,
                    _ => continue,
                }
            }
            if meta.is_dir() {
                found.insert(rel, (0, vec![]));
                folders.push(path);
            } else {
                found.insert(rel, (meta.mode(), std::fs::read(&path).unwrap()));
            }
        }
    }
    found
}

fn assert_same(copy: &Path, original: BTreeMap<PathBuf, (u32, Vec<u8>)>, follow: bool) {
    let copy = tree(copy, follow);
    assert_eq!(copy.keys().collect::<Vec<_>>(), original.keys().collect::<Vec<_>>());
    for (path, (mode, data)) in &original {
        assert!(copy[path] == (*mode, data.clone()), "{} differs", path.display());
    }
}

fn names(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
}

#[test]
fn a_listing_has_every_item_once_whatever_the_batches() {
    for (batch, count) in [(1, 40), (7, 1234), (100, 0), (100, 98), (100, 99), (100, 3000), (5000, 3000)] {
        let rig = Rig::new(&format!("list-{batch}-{count}"), Rules { batch, read: 1 << 20, commands: 0 });
        let dir = rig.dir.join("folder");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..count {
            std::fs::write(dir.join(format!("file{i}")), bytes(i % 50, i)).unwrap();
        }
        symlink("file1", dir.join("link")).unwrap();
        let listing = rig.run(rig.remote.list(&rig.path("folder"))).unwrap();
        assert_eq!(listing.entries.len(), count + 1, "{count} in batches of {batch}");
        assert_eq!(listing.entries.iter().map(|entry| entry.name.clone()).collect::<HashSet<_>>(), names(&dir));
        rig.assert_all_closed();
        // What isn't there, or isn't a folder, is still an error.
        assert_eq!(rig.run(rig.remote.list(&rig.path("missing"))).unwrap_err().kind, ErrorKind::NotFound);
        std::fs::write(rig.dir.join("file"), "x").unwrap();
        assert!(rig.run(rig.remote.list(&rig.path("file"))).is_err());
    }
}

#[test]
fn a_copy_without_a_shell_is_complete_or_nothing() {
    // Servers may answer a read with less than was asked for.
    for read in [1 << 20, 32 * 1024, 10_007] {
        check_copy(read);
    }
}

fn check_copy(read: usize) {
    let rig = Rig::new(&format!("copy-{read}"), Rules { batch: 100, read, commands: 0 });
    let (from, to) = (rig.dir.join("from"), rig.dir.join("to"));
    grow(&from);
    rig.run(rig.remote.copy(&rig.path("from"), &rig.path("to"), false)).unwrap();
    assert_same(&to, tree(&from, true), false);
    rig.assert_all_closed();
    let at_once = rig.seen.open_at_once.load(Ordering::SeqCst);
    assert!((8..=40).contains(&at_once), "{at_once} open at once");
    assert_eq!(rig.run(rig.remote.copy(&rig.path("from"), &rig.path("to"), false)).unwrap_err().kind, ErrorKind::Exists);

    // Files that got longer since they were listed are copied to their end.
    for len in [0, 10, 255 * 1024, 600_000] {
        std::fs::write(rig.dir.join("growing"), bytes(len, 1)).unwrap();
        rig.run(rig.remote.copy(&rig.path("growing"), &rig.path("grown"), true)).unwrap();
        assert_eq!(std::fs::metadata(rig.dir.join("grown")).unwrap().len(), len as u64 + 700_000);
        assert!(std::fs::read(rig.dir.join("grown")).unwrap() == std::fs::read(rig.dir.join("growing")).unwrap());
    }

    // Single files, small and large, and one over another.
    for (name, i) in [("file 1", 0), ("file 7", 1)] {
        rig.run(rig.remote.copy(&rig.path(&format!("from/{name}")), &rig.path("one"), i > 0)).unwrap();
        assert_eq!(std::fs::read(rig.dir.join("one")).unwrap(), std::fs::read(from.join(name)).unwrap());
    }

    // One file that can't be read: nothing is left of the copy, and what it would replace stays.
    std::fs::write(from.join("a/b/refused"), "secret").unwrap();
    let before = names(&rig.dir);
    for (target, replace) in [("new", false), ("one", true)] {
        let err = rig.run(rig.remote.copy(&rig.path("from"), &rig.path(target), replace)).unwrap_err();
        assert_eq!(err.kind, ErrorKind::PermissionDenied);
        rig.assert_all_closed();
        assert_eq!(names(&rig.dir), before);
    }
    assert_eq!(std::fs::read(rig.dir.join("one")).unwrap(), std::fs::read(from.join("file 7")).unwrap());
}

/// Opening a pipe waits for its other end, and the server answers nothing else meanwhile.
#[test]
fn a_copy_without_a_shell_leaves_out_pipes() {
    let rig = Rig::new("pipes", Rules { batch: 100, read: 1 << 20, commands: 0 });
    let from = rig.dir.join("from");
    std::fs::create_dir(&from).unwrap();
    std::fs::write(from.join("file"), "x").unwrap();
    let pipe = std::ffi::CString::new(rig.path("from/pipe")).unwrap();
    // SAFETY: a path that ends in NUL, as `mkfifo` reads it.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    rig.run(rig.remote.copy(&rig.path("from"), &rig.path("to"), false)).unwrap();
    assert_eq!(names(&rig.dir.join("to")), HashSet::from(["file".to_string()]));
    let err = rig.run(rig.remote.copy(&rig.path("from/pipe"), &rig.path("alone"), false)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    rig.assert_all_closed();
}

#[test]
fn a_delete_takes_the_folder_and_nothing_links_point_at() {
    let rig = Rig::new("delete", Rules { batch: 100, read: 1 << 20, commands: 0 });
    let (outside, gone) = (rig.dir.join("outside"), rig.dir.join("gone"));
    grow(&outside);
    grow(&gone);
    let kept = tree(&outside, false);
    symlink(&outside, gone.join("a/outside")).unwrap();
    symlink(outside.join("small1"), gone.join("a/b/file outside")).unwrap();
    symlink(&outside, rig.dir.join("link")).unwrap();
    rig.run(rig.remote.remove(&rig.path("gone"))).unwrap();
    rig.run(rig.remote.remove(&rig.path("link"))).unwrap();
    assert_eq!(names(&rig.dir), HashSet::from(["outside".to_string(), "known_hosts".into()]));
    assert_same(&outside, kept, false);

    // An item it may not remove stays, with the folders it is in.
    std::fs::write(outside.join("a/b/refused"), "x").unwrap();
    assert_eq!(rig.run(rig.remote.remove(&rig.path("outside"))).unwrap_err().kind, ErrorKind::PermissionDenied);
    assert!(outside.join("a/b/refused").exists());
    rig.assert_all_closed();
}

/// Each `from` and `to` in the rig's folder.
fn items(rig: &Rig, pairs: &[(String, Option<String>)]) -> Vec<(String, Option<String>)> {
    pairs.iter().map(|(from, to)| (rig.path(from), to.as_ref().map(|to| rig.path(to)))).collect()
}

#[test]
fn a_job_on_many_items_does_what_one_after_another_would() {
    // Servers that run many, two or no commands next to SFTP.
    for commands in [10, 2, 0] {
        let rig = Rig::new(&format!("job-{commands}"), Rules { batch: 100, read: 1 << 20, commands });
        let from = rig.dir.join("from");
        grow(&from);
        std::fs::remove_file(from.join("link to a file")).unwrap();
        std::fs::remove_file(from.join("a/link to a folder")).unwrap();
        std::fs::remove_file(from.join("a/link to nothing")).unwrap();
        let original = tree(&from, false);
        for name in ["copied", "moved"] {
            std::fs::create_dir(rig.dir.join(name)).unwrap();
        }
        // One is there already, to be replaced.
        std::fs::write(rig.dir.join("copied/small7"), "old").unwrap();
        std::fs::write(rig.dir.join("moved/small7"), "old").unwrap();
        let run = |op, pairs: &[(String, Option<String>)]| {
            let (progress, finished) = (Progress::default(), Mutex::default());
            rig.run(rig.remote.run_on_server(op, &items(&rig, pairs), true, &progress, &finished)).unwrap();
            assert_eq!(finished.into_inner().unwrap(), (0..pairs.len()).collect());
            assert_eq!(progress.done.load(Ordering::Relaxed), pairs.len() as u64);
        };
        let pairs = |from: &str, to: Option<&str>| -> Vec<_> {
            names(&rig.dir.join(from)).into_iter().map(|name| (format!("{from}/{name}"), to.map(|to| format!("{to}/{name}")))).collect()
        };
        run(ServerOp::Copy, &pairs("from", Some("copied")));
        assert_same(&rig.dir.join("copied"), original.clone(), false);
        assert_same(&from, original.clone(), false);
        run(ServerOp::Move, &pairs("from", Some("moved")));
        assert_same(&rig.dir.join("moved"), original.clone(), false);
        assert!(names(&from).is_empty());
        run(ServerOp::Delete, &pairs("moved", None));
        assert!(names(&rig.dir.join("moved")).is_empty());
        rig.assert_all_closed();
        let at_once = rig.seen.commands_at_once.load(Ordering::SeqCst);
        assert!(at_once <= commands.min(4), "{at_once} commands at once of {commands}");
        assert_eq!(rig.seen.commands.load(Ordering::SeqCst) > 0, commands > 0);

        // Items that depend on each other go in their order: each file moves up one place.
        std::fs::write(rig.dir.join("moved/0"), "0").unwrap();
        let chain: Vec<_> = (0..20).map(|i| (format!("moved/{i}"), Some(format!("moved/{}", i + 1)))).collect();
        run(ServerOp::Move, &chain);
        assert_eq!(names(&rig.dir.join("moved")), HashSet::from(["20".to_string()]));
    }
}

#[test]
fn a_failed_job_says_what_it_finished() {
    let rig = Rig::new("failed", Rules { batch: 100, read: 1 << 20, commands: 0 });
    let dir = rig.dir.join("from");
    std::fs::create_dir(&dir).unwrap();
    let pairs: Vec<_> =
        (0..200).map(|i| (if i == 50 { "from/refused".into() } else { format!("from/file{i}") }, None)).collect();
    for (name, _) in &pairs {
        std::fs::write(rig.dir.join(name), "x").unwrap();
    }
    let all = items(&rig, &pairs);
    let (progress, finished) = (Progress::default(), Mutex::default());
    let err = rig.run(rig.remote.run_on_server(ServerOp::Delete, &all, false, &progress, &finished)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PermissionDenied);
    // Exactly those it says are gone, and few after the one that failed.
    let finished = finished.into_inner().unwrap();
    for (i, (path, _)) in all.iter().enumerate() {
        assert_eq!(finished.contains(&i), !Path::new(path).exists(), "item {i}");
    }
    assert!((0..50).all(|i| finished.contains(&i)) && finished.len() < 50 + 2 * 32, "{} finished", finished.len());
    assert_eq!(progress.done.load(Ordering::Relaxed), finished.len() as u64);

    // Canceled: nothing more is started.
    let left = names(&dir);
    let progress = Progress::default();
    progress.cancel();
    let rest: Vec<_> = left.iter().filter(|name| *name != "refused").map(|name| (rig.path(&format!("from/{name}")), None)).collect();
    let err = rig.run(rig.remote.run_on_server(ServerOp::Delete, &rest, false, &progress, &Mutex::default())).unwrap_err();
    assert_eq!((err.kind, names(&dir)), (ErrorKind::Canceled, left));
}

/// Folders take long, so of those not begun yet, none is touched after a cancel or an error.
#[test]
fn a_cancel_or_an_error_leaves_the_folders_not_begun_alone() {
    const FOLDERS: usize = 30;
    const FILES: usize = 100;
    for (op, commands, cancel) in
        [(ServerOp::Delete, 0, true), (ServerOp::Delete, 0, false), (ServerOp::Copy, 0, true), (ServerOp::Copy, 10, true)]
    {
        let rig = Rig::new(&format!("stop-{op:?}-{commands}-{cancel}"), Rules { batch: 100, read: 1 << 20, commands });
        std::fs::create_dir(rig.dir.join("to")).unwrap();
        let pairs: Vec<_> =
            (0..FOLDERS).map(|i| (format!("folder{i}"), (op == ServerOp::Copy).then(|| format!("to/folder{i}")))).collect();
        for (name, _) in &pairs {
            std::fs::create_dir(rig.dir.join(name)).unwrap();
            for j in 0..FILES {
                std::fs::write(rig.dir.join(name).join(format!("file{j}")), "x").unwrap();
            }
        }
        if !cancel {
            std::fs::write(rig.dir.join("folder3/refused"), "x").unwrap();
        }
        let all = items(&rig, &pairs);
        let (progress, finished) = (Progress::default(), Mutex::default());
        let result = rig.run(async {
            let cancel_after_one = async {
                while cancel && progress.done.load(Ordering::Relaxed) == 0 {
                    tokio::time::sleep(Duration::from_micros(200)).await;
                }
                if cancel {
                    progress.cancel();
                }
            };
            tokio::join!(rig.remote.run_on_server(op, &all, false, &progress, &finished), cancel_after_one).0
        });
        let expected = if cancel { ErrorKind::Canceled } else { ErrorKind::PermissionDenied };
        assert_eq!(result.unwrap_err().kind, expected, "{op:?} with {commands} commands");
        let finished = finished.into_inner().unwrap();
        assert!(finished.len() < FOLDERS / 2, "{op:?} with {commands} commands: {} finished", finished.len());
        for (i, (from, to)) in all.iter().enumerate().filter(|(i, _)| cancel || *i != 3) {
            let done = finished.contains(&i);
            let files = |path: &str| std::fs::read_dir(path).map_or(0, |entries| entries.count());
            assert_eq!(files(from), if done && op == ServerOp::Delete { 0 } else { FILES }, "{op:?}, folder {i}");
            if let Some(to) = to {
                assert_eq!(files(to), if done { FILES } else { 0 }, "copy of folder {i}");
            }
        }
        // Nothing half done is left next to the copies.
        assert_eq!(names(&rig.dir.join("to")).len(), if op == ServerOp::Copy { finished.len() } else { 0 });
        rig.assert_all_closed();
    }
}
