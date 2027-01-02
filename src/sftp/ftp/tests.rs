use super::*;

mod downloads;

#[test]
fn mlsd_lines_say_what_each_entry_is_and_what_may_be_done_with_it() {
    let file = mlsx_facts("type=file;size=1234;modify=20240102030405.123;perm=rw;UNIX.mode=0640; notes; final.txt").unwrap();
    let raw = file.raw().unwrap();
    assert_eq!(raw.name, "notes; final.txt", "a name keeps its spaces and semicolons");
    assert_eq!((raw.seen, raw.size, raw.mode), (Seen::File, Some(1234), Some(0o640)));
    assert_eq!(raw.mtime, Some(1_704_164_645));
    assert_eq!(raw.access, Access { read: Allowed::Yes, write: Allowed::Yes, exec: Allowed::Unknown });

    let dir = mlsx_facts("Type=dir;Modify=20240102030405;Perm=el; private").unwrap().raw().unwrap();
    assert_eq!(dir.seen, Seen::Dir);
    assert_eq!(dir.access, Access { read: Allowed::Yes, write: Allowed::No, exec: Allowed::Yes });

    let link = mlsx_facts("type=OS.unix=slink:/srv/data;perm=r; data").unwrap().raw().unwrap();
    assert_eq!(link.seen, Seen::Link);

    // The folder itself says what may be done in it, and isn't an entry.
    let cdir = mlsx_facts("type=cdir;perm=flcdmpe; /home/alice").unwrap();
    assert!(cdir.raw().is_none());
    assert_eq!(cdir.access(true).write, Allowed::Yes);
    assert!(mlsx_facts("type=pdir;perm=el; ..").is_none());

    // Mixed-case fact names, values and symlink prefixes parse identically without allocating.
    let mixed = mlsx_facts("TYPE=OS.UNIX=SYMLINK:/target;PERM=RW;SIZE=99; mylink").unwrap().raw().unwrap();
    assert_eq!((mixed.seen, mixed.size), (Seen::Link, Some(99)));
    assert_eq!(mixed.access, Access { read: Allowed::Yes, write: Allowed::Yes, exec: Allowed::Unknown });
}

#[test]
fn ftp_time_matches_chrono_format_parser() {
    let cases = [
        "20240102030405",
        "20240229235959",
        "20240102030405.1",
        "20240102030405.123",
        "20240102030405.123456",
        "20240102030405.123456789",
        "20230229120000",
        "20240102030405.",
        "20240102030405.1234567890",
        "20240102030405x",
        "20241301000000",
        "not-a-timestamp",
    ];
    for value in cases {
        let expected = chrono::NaiveDateTime::parse_from_str(value, "%Y%m%d%H%M%S%.f").ok();
        assert_eq!(ftp_time(value), expected, "mismatch for {value:?}");
    }
    // RFC 3659 requires all 14 digits before optional fractional seconds.
    assert_eq!(ftp_time("2024010203040"), None);
}

#[test]
#[ignore = "MLSD parsing micro-benchmark"]
fn bench_mlsd_parsing() {
    let lines: Vec<String> = (0..10_000)
        .map(|i| format!("type=file;size={};modify=20240102030405.123;perm=rw;UNIX.mode=0644;UNIX.uid=1000;UNIX.gid=1000; file_{i}.log", i * 137))
        .collect();
    let t0 = std::time::Instant::now();
    let mut parsed = 0usize;
    for line in &lines {
        if let Some(f) = mlsx_facts(line)
            && let Some(raw) = f.raw()
        {
            parsed += raw.name.len();
        }
    }
    let fast = t0.elapsed();
    let t0 = std::time::Instant::now();
    let mut ts_ok = 0usize;
    for _ in 0..10_000 {
        if chrono::NaiveDateTime::parse_from_str("20240102030405.123", "%Y%m%d%H%M%S%.f").is_ok() {
            ts_ok += 1;
        }
    }
    let chrono_only = t0.elapsed();
    let t0 = std::time::Instant::now();
    let mut fast_ts = 0usize;
    for _ in 0..10_000 {
        if ftp_time("20240102030405.123").is_some() {
            fast_ts += 1;
        }
    }
    let fast_only = t0.elapsed();
    eprintln!(
        "10k MLSD lines={fast:?} (bytes={parsed}); 10k ftp_time={fast_only:?} vs chrono={chrono_only:?} ({:.2}x, ok={fast_ts}/{ts_ok})",
        chrono_only.as_secs_f64() / fast_only.as_secs_f64(),
    );
}

#[test]
fn mlst_names_the_entry_by_its_last_part() {
    let raw = parse_mlsx(" type=file;size=3; /pub/readme.txt").unwrap();
    assert_eq!((raw.name.as_str(), raw.seen, raw.size), ("readme.txt", Seen::File, Some(3)));
    let dir = parse_mlsx(" type=cdir;perm=el; /pub").unwrap();
    assert_eq!(dir.seen, Seen::Dir);
}

#[test]
fn unix_list_lines_keep_their_permissions_and_links() {
    let file = parse_list_line("-rwxr-x--- 1 alice staff 4096 Jan 02 03:04 run.sh").unwrap();
    assert_eq!((file.name.as_str(), file.seen, file.size, file.mode), ("run.sh", Seen::File, Some(4096), Some(0o750)));
    let dir = parse_list_line("drwxr-xr-x 2 0 0 4096 Mar 01  2023 backups").unwrap();
    assert_eq!((dir.seen, dir.mode), (Seen::Dir, Some(0o755)));
    let link = parse_list_line("lrwxrwxrwx 1 0 0 9 Mar 01  2023 latest -> backups").unwrap();
    assert_eq!((link.name.as_str(), link.seen), ("latest", Seen::Link));
    assert!(parse_list_line("total 12").is_none());
    assert!(parse_list_line("drwxr-xr-x 2 0 0 4096 Mar 01  2023 ..").is_none());
}

/// `ls`, which many FTP servers run for LIST, marks the permissions of files with an ACL, a SELinux
/// context or extended attributes.
#[test]
fn unix_list_lines_with_marked_permissions_are_read_too() {
    for mark in ['+', '.', '@'] {
        let file = parse_list_line(&format!("-rw-r-----{mark} 1 alice staff 4096 Jan 02 03:04 a  b.txt")).unwrap();
        assert_eq!((file.name.as_str(), file.seen, file.size, file.mode), ("a  b.txt", Seen::File, Some(4096), Some(0o640)));
        let link = format!("lrwxrwxrwx{mark} 1 0 0 9 Mar 01  2023 latest -> backups");
        assert_eq!(parse_list_line(&link).unwrap().seen, Seen::Link);
        let mut raws = [Raw::unknown("latest", Seen::Dir)];
        mark_links(&mut raws, &[link]);
        assert_eq!(raws[0].seen, Seen::Link);
    }
}

/// Without MLST, a folder's listing says what is there. What a server leaves out of it isn't free
/// to write over.
#[test]
fn a_file_the_server_does_not_list_is_not_written_over() {
    let existing = fake::Node::File(b"existing".to_vec());
    let mut fs = fake::Fs::with(&[("/.htaccess", existing.clone()), ("/notes", fake::Node::File(b"notes".to_vec()))]);
    fs.hide_dotfiles_in_list = true;
    let fs = std::sync::Arc::new(Mutex::new(fs));
    let (runtime, ftp) = fake_ftp(&fs, false);
    let local = std::env::temp_dir().join(format!("komando-ftp-unlisted-{}", crate::model::new_id()));
    std::fs::write(&local, b"new").unwrap();
    runtime.block_on(async {
        let uploaded = ftp.upload(&local, "/", ".htaccess", false, &Progress::default()).await;
        assert_eq!(uploaded.unwrap_err().kind, ErrorKind::Exists);
        assert_eq!(ftp.rename("/notes", "/.htaccess").await.unwrap_err().kind, ErrorKind::Exists);
        assert!(ftp.exists("/.htaccess").await.unwrap());
        assert!(!ftp.exists("/.missing").await.unwrap());
    });
    std::fs::remove_file(local).unwrap();
    assert_eq!(fs.lock().unwrap().nodes.get("/.htaccess"), Some(&existing));
}

#[test]
fn a_folder_with_a_quote_in_its_name_is_browsed_as_any_other() {
    use fake::Node::{Dir, File};
    for mlsd in [true, false] {
        let fs = fake::Fs::with(&[("/5\" disks", Dir), ("/5\" disks/list", File(b"data".to_vec()))]);
        let (runtime, ftp) = fake_ftp(&std::sync::Arc::new(Mutex::new(fs)), mlsd);
        runtime.block_on(async {
            let listing = ftp.list("/5\" disks").await.unwrap();
            assert_eq!(listing.path, "/5\" disks");
            assert_eq!(listing.entries[0].path, "/5\" disks/list");
            assert!(ftp.exists(&listing.entries[0].path).await.unwrap());
        });
    }
}

/// The file being replaced is moved aside first. If the answer to that is lost along with the
/// connection, the move may have happened: the file mustn't be left under its hidden name.
#[test]
fn a_replaced_file_goes_back_when_the_connection_is_lost_as_it_moves_aside() {
    use fake::Node::File;
    let fs = fake::Fs::with(&[("/new", File(b"new".to_vec())), ("/old", File(b"old".to_vec()))]);
    let fs = std::sync::Arc::new(Mutex::new(fs));
    let (runtime, ftp) = fake_ftp(&fs, true);
    fs.lock().unwrap().drop_after_rename = true;
    let err = runtime.block_on(ftp.rename_replacing("/new", "/old")).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connection);
    let nodes = fs.lock().unwrap().nodes.clone();
    assert_eq!(nodes, [("/new".into(), File(b"new".to_vec())), ("/old".into(), File(b"old".to_vec()))].into());
}

#[test]
fn windows_list_lines_are_read_too() {
    let dir = parse_list_line("10-19-20  03:19PM       <DIR>          pub").unwrap();
    assert_eq!((dir.name.as_str(), dir.seen, dir.size, dir.mode), ("pub", Seen::Dir, None, None));
    let file = parse_list_line("04-08-14  03:09PM                  403 readme.txt").unwrap();
    assert_eq!((file.seen, file.size), (Seen::File, Some(403)));
}

#[test]
fn listed_links_show_as_links_to_what_they_point_at() {
    let mut raw = parse_list_line("lrwxrwxrwx 1 0 0 9 Mar 01  2023 latest -> backups").unwrap();
    raw.seen = Seen::Dir;
    let entry = raw.entry("/srv", true);
    assert_eq!((entry.path.as_str(), entry.kind, entry.link), ("/srv/latest", Kind::Dir, true));
    assert!(entry.mode_string().starts_with('l'));
}

#[test]
fn replies_read_without_their_codes() {
    let reply = suppaftp::types::Response::new(Status::FileUnavailable, b"550-Can't open it:\r\n550 No such file or directory.\r\n".to_vec());
    assert_eq!(reply_text(&reply), "Can't open it: No such file or directory.");
    assert!(is_missing(&reply));
    assert_eq!(reply_error(&reply).kind, ErrorKind::NotFound);
    let denied = suppaftp::types::Response::new(Status::FileUnavailable, b"550 Permission denied.\r\n".to_vec());
    assert!(!is_missing(&denied));
    assert_eq!(reply_error(&denied).kind, ErrorKind::PermissionDenied);
    let full = suppaftp::types::Response::new(Status::ExceededStorage, b"552 Quota exceeded\r\n".to_vec());
    assert_eq!(reply_error(&full).message, "No space left on the server");
}

/// Against a real server: `KOMANDO_FTP_TEST=address:port:user:password:tls` (or `plain`), on
/// a server whose user may write to its home folder. `KOMANDO_FTP_TEST_LIST` browses it as
/// a server without MLSD. Run with `--ignored`. A self-signed
/// certificate is trusted on first use, as the user would.
#[test]
#[ignore = "needs an FTP server: set KOMANDO_FTP_TEST"]
fn a_live_server_does_everything_the_browser_asks() {
    let Ok(spec) = std::env::var("KOMANDO_FTP_TEST") else { return };
    let parts: Vec<&str> = spec.split(':').collect();
    let [address, port, user, password, security] = parts[..] else { panic!("address:port:user:password:tls|plain") };
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut server = Server { address: address.into(), port: port.parse().unwrap(), tls: None };
        if security == "tls" {
            server.tls = Some(Tls::new(None).unwrap());
        }
        let mut stream = match connect(&server).await {
            Ok(stream) => stream,
            Err(Refusal::Untrusted(certificate)) => {
                server.tls = Some(Tls::new(Some(tls::fingerprint(&certificate))).unwrap());
                connect(&server).await.expect("the pinned certificate is accepted")
            }
            Err(err) => panic!("{err}"),
        };
        let features = Features::ask(&mut stream).await.unwrap();
        // As a server without MLSD and MLST is browsed: with LIST.
        let features = Features { mlsd: features.mlsd && std::env::var_os("KOMANDO_FTP_TEST_LIST").is_none(), ..features };
        let wrong = Login { user: user.into(), password: Zeroizing::new("wrong".into()) };
        let refused = sign_in(&mut stream, &wrong, &features).await;
        assert!(matches!(refused, Err(Refusal::SignIn(_))), "{refused:?}");
        let mut stream = connect(&server).await.unwrap();
        let login = Login { user: user.into(), password: Zeroizing::new(password.into()) };
        sign_in(&mut stream, &login, &features).await.unwrap();
        let ftp = Ftp::new(server, login, features, stream).await;

        let work = join(&ftp.home, &format!("komando-test-{}", crate::model::new_id()));
        ftp.mkdir(&work).await.unwrap();
        assert_eq!(ftp.mkdir(&work).await.unwrap_err().kind, ErrorKind::Exists);

        let local = std::env::temp_dir().join(format!("komando-ftp-live-{}", crate::model::new_id()));
        std::fs::create_dir_all(local.join("tree/inner")).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(local.join("big.bin"), &big).unwrap();
        for i in 0..6 {
            std::fs::write(local.join(format!("tree/f{i}.txt")), format!("file {i}")).unwrap();
        }
        std::fs::write(local.join("tree/inner/deep.txt"), "deep").unwrap();
        std::fs::write(local.join("tree/.hidden"), "hidden").unwrap();

        let progress = Progress::default();
        let uploaded = ftp.upload(&local.join("big.bin"), &work, "big.bin", false, &progress).await.unwrap();
        assert_eq!(progress.done.load(Ordering::Relaxed), big.len() as u64);
        assert_eq!(ftp.upload(&local.join("big.bin"), &work, "big.bin", false, &Progress::default()).await.unwrap_err().kind, ErrorKind::Exists);
        ftp.upload(&local.join("big.bin"), &work, "big.bin", true, &Progress::default()).await.unwrap();
        ftp.upload(&local.join("tree"), &work, "tree", false, &Progress::default()).await.unwrap();

        let listing = ftp.list(&work).await.unwrap();
        let names: HashSet<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, HashSet::from(["big.bin", "tree"]), "no partial files left: {names:?}");
        let file = listing.entries.iter().find(|e| e.name == "big.bin").unwrap();
        assert_eq!((file.kind, file.size, file.path.as_str()), (Kind::File, Some(big.len() as u64), uploaded.as_str()));
        let tree = ftp.list(&join(&work, "tree")).await.unwrap();
        assert!(tree.entries.iter().any(|e| e.name == ".hidden"), "hidden files are listed");
        assert_eq!(tree.entries.len(), 8);

        let down = local.join("down");
        let saved = ftp.download(&uploaded, &down, &Progress::default()).await.unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), big);
        let saved_tree = ftp.download(&join(&work, "tree"), &down, &Progress::default()).await.unwrap();
        assert_eq!(std::fs::read_to_string(saved_tree.join("inner/deep.txt")).unwrap(), "deep");
        assert_eq!(std::fs::read_to_string(saved_tree.join("f5.txt")).unwrap(), "file 5");

        ftp.copy(&join(&work, "tree"), &join(&work, "copy"), false).await.unwrap();
        assert!(ftp.exists(&join(&work, "copy/inner/deep.txt")).await.unwrap());
        assert_eq!(ftp.rename(&join(&work, "copy"), &join(&work, "tree")).await.unwrap_err().kind, ErrorKind::Exists);
        ftp.rename_replacing(&join(&work, "copy"), &join(&work, "tree")).await.unwrap();
        assert!(!ftp.exists(&join(&work, "copy")).await.unwrap());
        ftp.rename(&uploaded, &join(&work, "renamed.bin")).await.unwrap();

        // Canceled: nothing half-written is left on either side.
        let canceled = Progress::default();
        canceled.cancel.store(true, Ordering::Relaxed);
        assert_eq!(ftp.upload(&local.join("big.bin"), &work, "again.bin", false, &canceled).await.unwrap_err().kind, ErrorKind::Canceled);
        let left = ftp.list(&work).await.unwrap();
        assert!(!left.entries.iter().any(|e| e.name.ends_with(crate::sftp::PARTIAL_SUFFIX)), "a partial is left behind");

        ftp.remove(&work).await.unwrap();
        assert!(!ftp.exists(&work).await.unwrap());
        let _ = std::fs::remove_dir_all(&local);
    });
}

/// A plain FTP server on a made-up filesystem, with links followed as a Unix server's are:
/// MLSD and MLST describe a link by what it points at, LIST shows it as a link.
mod fake {
    use std::collections::BTreeMap;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug, PartialEq)]
    pub enum Node {
        Dir,
        File(Vec<u8>),
        Link(String),
    }

    #[derive(Default)]
    pub enum Restart {
        #[default]
        Supported,
        Refused,
        Ignored,
    }

    #[derive(Default)]
    pub struct Fs {
        pub nodes: BTreeMap<String, Node>,
        /// Folders nothing in may be deleted.
        pub read_only: Vec<String>,
        pub modified: &'static str,
        pub restart: Restart,
        pub interrupt: Option<usize>,
        /// Source offset and payload length of each RETR.
        pub downloads: Vec<(usize, usize)>,
        /// Omit dotfiles from LIST replies (as servers that reject `LIST -a` do).
        pub hide_dotfiles_in_list: bool,
        /// Close the connection once the next rename is done, without saying that it is.
        pub drop_after_rename: bool,
    }

    fn parent(path: &str) -> &str {
        match path.rfind('/') {
            Some(0) | None => "/",
            Some(i) => &path[..i],
        }
    }

    impl Fs {
        pub fn with(nodes: &[(&str, Node)]) -> Self {
            Self {
                nodes: nodes.iter().map(|(path, node)| (path.to_string(), node.clone())).collect(),
                modified: "20240102030405.123",
                ..Self::default()
            }
        }

        /// `path` with every link in it followed.
        fn real(&self, path: &str) -> String {
            let mut real = String::new();
            for part in path.split('/').filter(|part| !part.is_empty()) {
                real = format!("{real}/{part}");
                if let Some(Node::Link(target)) = self.nodes.get(&real) {
                    real = target.clone();
                }
            }
            if real.is_empty() { "/".into() } else { real }
        }

        /// `path` with the links leading to it followed, not a link it is itself.
        fn unfollowed(&self, path: &str) -> String {
            let dir = self.real(parent(path));
            let name = &path[path.rfind('/').map_or(0, |i| i + 1)..];
            if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
        }

        fn followed(&self, path: &str) -> Option<Node> {
            let real = self.real(path);
            if real == "/" { Some(Node::Dir) } else { self.nodes.get(&real).cloned() }
        }

        fn children(&self, dir: &str) -> Vec<(String, Node)> {
            let prefix = if dir == "/" { "/".to_string() } else { format!("{dir}/") };
            self.nodes
                .iter()
                .filter_map(|(path, node)| path.strip_prefix(&prefix).filter(|name| !name.contains('/')).map(|name| (name.to_string(), node.clone())))
                .collect()
        }

        fn facts(&self, node: &Node) -> String {
            match node {
                Node::Dir => "type=dir;perm=elcdf;".into(),
                Node::File(bytes) => format!("type=file;size={};modify={};perm=rdw;", bytes.len(), self.modified),
                Node::Link(target) => self.followed(target).map_or_else(|| "type=file;".into(), |node| self.facts(&node)),
            }
        }
    }

    pub fn serve(fs: Arc<Mutex<Fs>>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let fs = fs.clone();
                std::thread::spawn(move || session(socket, &fs));
            }
        });
        port
    }

    fn session(mut socket: TcpStream, fs: &Mutex<Fs>) {
        let _ = socket.write_all(b"220 Fake\r\n");
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut cwd = "/".to_string();
        let mut data: Option<TcpListener> = None;
        let mut offset = 0;
        let mut rename_from: Option<String> = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
            let path = if arg.starts_with('/') {
                arg.to_string()
            } else if cwd == "/" {
                format!("/{arg}")
            } else {
                format!("{cwd}/{arg}")
            };
            let mut fs = fs.lock().unwrap();
            let mut transfer = |payload: Result<Vec<u8>, &str>, socket: &mut TcpStream| -> String {
                let listener = data.take();
                match (payload, listener) {
                    (Ok(payload), Some(listener)) => {
                        let _ = socket.write_all(b"150 Here it comes\r\n");
                        let (mut out, _) = listener.accept().unwrap();
                        let _ = out.write_all(&payload);
                        drop(out);
                        "226 Done".into()
                    }
                    (Err(why), _) => format!("550 {why}"),
                    (Ok(_), None) => "425 No data connection".into(),
                }
            };
            let reply = match command.to_ascii_uppercase().as_str() {
                "USER" => "331 Password".into(),
                "PASS" => "230 In".into(),
                "TYPE" | "OPTS" => "200 OK".into(),
                // A quote in the path is doubled (RFC 959).
                "PWD" => format!("257 \"{}\" is the current folder", cwd.replace('"', "\"\"")),
                "CWD" => match fs.followed(&path) {
                    Some(Node::Dir) => {
                        cwd = if path.len() > 1 { path.trim_end_matches('/').to_string() } else { path };
                        "250 OK".into()
                    }
                    _ => "550 No such folder.".into(),
                },
                "PASV" => {
                    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                    let port = listener.local_addr().unwrap().port();
                    data = Some(listener);
                    format!("227 Entering Passive Mode (127,0,0,1,{},{})", port >> 8, port & 255)
                }
                "MLST" => match fs.followed(&path) {
                    Some(node) => format!("250-Listing\r\n {} {path}\r\n250 End", fs.facts(&node)),
                    None => "550 No such file.".into(),
                },
                "MLSD" => {
                    let lines: String = fs.children(&fs.real(&cwd)).iter().map(|(name, node)| format!("{} {name}\r\n", fs.facts(node))).collect();
                    transfer(Ok(lines.into_bytes()), &mut socket)
                }
                "LIST" => {
                    if fs.hide_dotfiles_in_list && arg == "-a" {
                        "550 No such file.".into()
                    } else {
                        let lines: String = fs
                            .children(&fs.real(&cwd))
                            .iter()
                            .filter(|(name, _)| !fs.hide_dotfiles_in_list || !name.starts_with('.'))
                            .map(|(name, node)| match node {
                                Node::Dir => format!("drwxr-xr-x 2 0 0 0 Jan 01  2024 {name}\r\n"),
                                Node::File(bytes) => format!("-rw-r--r-- 1 0 0 {} Jan 01  2024 {name}\r\n", bytes.len()),
                                Node::Link(target) => format!("lrwxrwxrwx 1 0 0 1 Jan 01  2024 {name} -> {target}\r\n"),
                            })
                            .collect();
                        transfer(Ok(lines.into_bytes()), &mut socket)
                    }
                }
                "SIZE" => match fs.followed(&path) {
                    Some(Node::File(bytes)) => format!("213 {}", bytes.len()),
                    _ => "550 No such file.".into(),
                },
                "MDTM" => format!("213 {}", fs.modified),
                "REST" => match fs.restart {
                    Restart::Supported => {
                        offset = arg.parse().unwrap();
                        "350 Restart accepted".into()
                    }
                    Restart::Refused => "502 No restart".into(),
                    Restart::Ignored => "350 Restart accepted".into(),
                },
                "RETR" => match fs.followed(&path) {
                    Some(Node::File(bytes)) => {
                        let start = std::mem::take(&mut offset);
                        let mut payload = bytes[start..].to_vec();
                        // Only a file longer than the cut is cut off: files of a selection are fetched
                        // at once, so a small one asked for first would use up the interruption.
                        let cut = fs.interrupt.take_if(|cut| payload.len() > *cut);
                        if let Some(cut) = cut {
                            payload.truncate(cut);
                        }
                        fs.downloads.push((start, payload.len()));
                        let result = transfer(Ok(payload), &mut socket);
                        if cut.is_some() && result.starts_with("226") {
                            "426 Transfer interrupted".into()
                        } else {
                            result
                        }
                    }
                    _ => transfer(Err("No such file."), &mut socket),
                }
                "STOR" => match data.take() {
                    Some(listener) => {
                        let _ = socket.write_all(b"150 Send it\r\n");
                        let (mut input, _) = listener.accept().unwrap();
                        let mut bytes = vec![];
                        let _ = std::io::Read::read_to_end(&mut input, &mut bytes);
                        fs.nodes.insert(path, Node::File(bytes));
                        "226 Stored".into()
                    }
                    None => "425 No data connection".into(),
                },
                "MKD" => match fs.followed(parent(&path)) {
                    Some(Node::Dir) if !fs.nodes.contains_key(&path) => {
                        fs.nodes.insert(path.clone(), Node::Dir);
                        format!("257 \"{path}\" created")
                    }
                    _ => "550 Can't create it.".into(),
                },
                "RNFR" => match fs.nodes.contains_key(&path) {
                    true => {
                        rename_from = Some(path);
                        "350 Go on".into()
                    }
                    false => "550 No such file.".into(),
                },
                "RNTO" => match rename_from.take() {
                    Some(from) => {
                        // It and everything in it.
                        let inside = format!("{from}/");
                        let moved: Vec<String> =
                            fs.nodes.keys().filter(|key| **key == from || key.starts_with(&inside)).cloned().collect();
                        for key in moved {
                            let node = fs.nodes.remove(&key).unwrap();
                            fs.nodes.insert(format!("{path}{}", &key[from.len()..]), node);
                        }
                        if std::mem::take(&mut fs.drop_after_rename) {
                            return;
                        }
                        "250 Renamed".into()
                    }
                    None => "503 RNFR first".into(),
                },
                "DELE" => {
                    let target = fs.unfollowed(&path);
                    if fs.read_only.iter().any(|dir| *dir == parent(&target)) {
                        "550 Permission denied.".into()
                    } else {
                        match fs.nodes.get(&target) {
                            Some(Node::Dir) => "550 Is a directory.".into(),
                            Some(_) => {
                                fs.nodes.remove(&target);
                                "250 Deleted".into()
                            }
                            None => "550 No such file.".into(),
                        }
                    }
                }
                "RMD" => {
                    let target = fs.unfollowed(&path);
                    if fs.nodes.get(&target) == Some(&Node::Dir) && fs.children(&target).is_empty() && !fs.read_only.contains(&parent(&target).to_string()) {
                        fs.nodes.remove(&target);
                        "250 Removed".into()
                    } else {
                        "550 Can't remove it.".into()
                    }
                }
                "QUIT" => {
                    let _ = socket.write_all(b"221 Bye\r\n");
                    return;
                }
                _ => "502 Not here".into(),
            };
            drop(fs);
            if socket.write_all(format!("{reply}\r\n").as_bytes()).is_err() {
                return;
            }
        }
    }
}

fn fake_ftp(fs: &std::sync::Arc<std::sync::Mutex<fake::Fs>>, mlsd: bool) -> (tokio::runtime::Runtime, Ftp) {
    let port = fake::serve(fs.clone());
    fake_ftp_at(port, mlsd)
}

fn fake_ftp_at(port: u16, mlsd: bool) -> (tokio::runtime::Runtime, Ftp) {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let ftp = fake_ftp_on(&runtime, port, mlsd);
    (runtime, ftp)
}

/// A connection to the fake server on `port`, made on `runtime`.
fn fake_ftp_on(runtime: &tokio::runtime::Runtime, port: u16, mlsd: bool) -> Ftp {
    runtime.block_on(async {
        let server = Server { address: "127.0.0.1".into(), port, tls: None };
        let mut stream = connect(&server).await.unwrap();
        let features = Features { mlsd, utf8: false };
        let login = Login { user: "alice".into(), password: Zeroizing::new("secret".into()) };
        sign_in(&mut stream, &login, &features).await.unwrap();
        Ftp::new(server, login, features, stream).await
    })
}

#[test]
fn copies_between_servers_keep_the_tree_and_leave_nothing_behind() {
    use fake::Node::{Dir, File};
    use std::sync::Arc;

    let temp_dirs = || {
        std::fs::read_dir(std::env::temp_dir()).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("komando-copy-")).count()
    };
    let before = temp_dirs();
    let from = Arc::new(Mutex::new(fake::Fs::with(&[
        ("/notes.txt", File(b"hello".to_vec())),
        ("/tree", Dir),
        ("/tree/a", Dir),
        ("/tree/a/file", File(b"data".to_vec())),
        ("/tree/empty", Dir),
        // Names Windows doesn't take.
        ("/tree/a:b", Dir),
        ("/tree/a:b/12:30", File(vec![])),
    ])));
    let to = Arc::new(Mutex::new(fake::Fs::with(&[("/in", Dir), ("/in/notes.txt", File(b"old".to_vec()))])));
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let source = crate::sftp::Remote::ftp(Arc::new(fake_ftp_on(&runtime, fake::serve(from.clone()), true)));
    let target = crate::sftp::Remote::ftp(Arc::new(fake_ftp_on(&runtime, fake::serve(to.clone()), true)));
    runtime.block_on(async {
        let progress = Progress::default();
        assert_eq!(source.copy_to("/tree", &target, "/in", "tree", false, &progress).await.unwrap(), "/in/tree");
        // Both halves counted as one: the folder's 4 bytes.
        assert_eq!((progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed)), (4, 4));
        // A name taken there is kept unless replacing was asked for.
        let taken = source.copy_to("/notes.txt", &target, "/in", "notes.txt", false, &Progress::default()).await;
        assert_eq!(taken.unwrap_err().kind, ErrorKind::Exists);
        source.copy_to("/notes.txt", &target, "/in", "notes.txt", true, &Progress::default()).await.unwrap();
        // Canceled before it starts: nothing is copied.
        let canceled = Progress::default();
        canceled.cancel();
        let result = source.copy_to("/notes.txt", &target, "/in", "later.txt", false, &canceled).await;
        assert_eq!(result.unwrap_err().kind, ErrorKind::Canceled);
    });
    let to = to.lock().unwrap();
    assert_eq!(to.nodes.get("/in/tree/a/file"), Some(&File(b"data".to_vec())));
    assert_eq!(to.nodes.get("/in/tree/empty"), Some(&Dir));
    assert_eq!(to.nodes.get("/in/tree/a:b/12:30"), Some(&File(vec![])));
    assert_eq!(to.nodes.get("/in/notes.txt"), Some(&File(b"hello".to_vec())));
    assert!(!to.nodes.contains_key("/in/later.txt"));
    // No partial left on the server, nor the folder it went through here.
    assert!(to.nodes.keys().all(|key| !key.contains("komando-part")), "{:?}", to.nodes.keys());
    assert_eq!(temp_dirs(), before);
}

/// FTP copies through this computer, which can't hold every name a server has.
#[test]
fn copies_keep_names_this_computer_does_not_take() {
    use fake::Node::{Dir, File};
    use std::sync::Arc;

    let names = ["tree/12:30.log", "tree/README", "tree/readme", "tree/aux.c", "tree/end.", "tree/a:b/c?d", "tree/tab\there"];
    let mut fs = fake::Fs::with(&[("/tree", Dir), ("/tree/a:b", Dir), ("/tree/a:empty", Dir)]);
    for name in names {
        fs.nodes.insert(format!("/{name}"), File(name.into()));
    }
    let fs = Arc::new(Mutex::new(fs));
    let (runtime, ftp) = fake_ftp(&fs, true);
    runtime.block_on(ftp.copy("/tree", "/copy", false)).unwrap();
    let nodes = &fs.lock().unwrap().nodes;
    for name in names {
        let path = name.replacen("tree", "/copy", 1);
        assert_eq!(nodes.get(&path), Some(&File(name.into())), "{path} among {:?}", nodes.keys());
    }
    assert_eq!(nodes.get("/copy/a:empty"), Some(&Dir));
    assert_eq!(nodes.keys().filter(|path| path.starts_with("/copy/")).count(), names.len() + 2);
}

/// A command given up before its reply came must not hand the connection on: the reply would be
/// read as the next command's.
#[test]
fn a_connection_with_a_reply_unread_is_not_reused() {
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fake::Fs::with(&[("/dir", fake::Node::Dir)])));
    let (runtime, ftp) = fake_ftp(&fs, true);
    runtime.block_on(async {
        let mut c = ftp.conn().await.unwrap();
        let result = c.cwd("/dir").await;
        c.settle(result).unwrap();
        assert!(futures::FutureExt::now_or_never(c.pwd()).is_none(), "answered already");
        drop(c);
        assert!(ftp.idle.lock().unwrap().is_empty());
        assert!(ftp.exists("/dir").await.unwrap());
        assert!(!ftp.exists("/missing").await.unwrap());
    });
}

#[test]
fn folder_downloads_start_from_home_and_keep_the_complete_tree() {
    use fake::Node::{Dir, File, Link};
    use std::sync::Arc;

    let local = std::env::temp_dir().join(format!("komando-ftp-folders-{}", crate::model::new_id()));
    for mlsd in [true, false] {
        let mut fs = fake::Fs::with(&[
            ("/other", Dir),
            ("/tree", Dir),
            ("/tree/a", Dir),
            ("/tree/a/deep", Dir),
            ("/tree/a/deep/file", File(b"data".to_vec())),
            ("/tree/b", Dir),
            ("/tree/b/.hidden", File(b"hidden".to_vec())),
            ("/tree/empty", Dir),
        ]);
        // MLSD calls these folders; the second would never end.
        fs.nodes.insert("/tree/shortcut".into(), Link("/other".into()));
        fs.nodes.insert("/tree/a/loop".into(), Link("/tree".into()));
        let fs = Arc::new(Mutex::new(fs));
        let (runtime, ftp) = fake_ftp(&fs, mlsd);
        runtime.block_on(async {
            ftp.list("/other").await.unwrap();
            let progress = Progress::default();
            let saved = ftp.download("tree", &local, &progress).await.unwrap();
            assert_eq!(std::fs::read(saved.join("a/deep/file")).unwrap(), b"data");
            assert_eq!(std::fs::read(saved.join("b/.hidden")).unwrap(), b"hidden");
            assert!(saved.join("empty").is_dir());
            assert!(!saved.join("shortcut").exists() && !saved.join("a/loop").exists());
            assert_eq!(progress.done.load(Ordering::Relaxed), 10);
            assert_eq!(progress.total.load(Ordering::Relaxed), 10);
        });
    }
    std::fs::remove_dir_all(local).unwrap();
}

use downloads::delay_proxy;

/// "Makefile" and "makefile" are two files to Linux, on the server and here.
#[cfg(target_os = "linux")]
#[test]
fn folder_downloads_keep_names_that_differ_only_in_case() {
    use fake::Node::{Dir, File};

    let local = std::env::temp_dir().join(format!("komando-ftp-case-{}", crate::model::new_id()));
    let fs = std::sync::Arc::new(Mutex::new(fake::Fs::with(&[
        ("/src", Dir),
        ("/src/Makefile", File(b"upper".to_vec())),
        ("/src/makefile", File(b"lower".to_vec())),
        ("/src/Net", Dir),
        ("/src/Net/a.h", File(b"A".to_vec())),
        ("/src/net", Dir),
        ("/src/net/a.h", File(b"a".to_vec())),
    ])));
    let (runtime, ftp) = fake_ftp(&fs, true);
    let saved = runtime.block_on(ftp.download("/src", &local, &Progress::default())).unwrap();
    let read = |rel: &str| std::fs::read_to_string(saved.join(rel)).unwrap_or_default();
    assert_eq!([read("Makefile"), read("makefile"), read("Net/a.h"), read("net/a.h")], ["upper", "lower", "A", "a"]);
    std::fs::remove_dir_all(local).unwrap();
}

#[test]
fn selection_downloads_keep_each_outcome_with_mlsd_and_list() {
    use crate::sftp::{DownloadRequest, Remote};
    use fake::Node::{Dir, File};
    use futures::StreamExt as _;
    use std::sync::Arc;

    let local = std::env::temp_dir().join(format!("komando-ftp-selection-{}", crate::model::new_id()));
    for mlsd in [true, false] {
        let fs = Arc::new(Mutex::new(fake::Fs::with(&[
            ("/tree", Dir),
            ("/tree/file", File(b"data".to_vec())),
        ])));
        let (runtime, ftp) = fake_ftp(&fs, mlsd);
        let remote = Remote::ftp(Arc::new(ftp));
        let requests = (0..10).map(|id| {
            let progress = Arc::new(Progress::default());
            progress.cancel.store(id == 1, Ordering::Relaxed);
            let path = if id == 0 { "/tree/absent" } else { "/tree/file" }.into();
            DownloadRequest { id, path, progress, retry: Arc::default() }
        }).collect();
        let outcomes = runtime.block_on(remote.download_many(&local, requests).collect::<Vec<_>>());
        assert_eq!(outcomes.len(), 10);
        let mut saved = HashSet::new();
        for (id, result) in outcomes {
            match id {
                0 => assert_eq!(result.unwrap_err().kind, ErrorKind::NotFound),
                1 => assert_eq!(result.unwrap_err().kind, ErrorKind::Canceled),
                _ => {
                    let path = result.unwrap();
                    assert_eq!(std::fs::read(&path).unwrap(), b"data");
                    assert!(saved.insert(path));
                }
            }
        }
    }
    std::fs::remove_dir_all(local).unwrap();
}

#[test]
fn a_queued_selection_file_ends_as_soon_as_it_is_canceled() {
    use crate::sftp::{DownloadRequest, Remote};
    use fake::Node::{Dir, File};
    use futures::StreamExt as _;
    use std::sync::Arc;

    // More files than the selection starts at once (eight on FTP), each in its own folder
    // so none waits for a shared listing.
    let mut nodes = vec![];
    for id in 0..9 {
        nodes.push((format!("/d{id}"), Dir));
        nodes.push((format!("/d{id}/file"), File(b"data".to_vec())));
    }
    let nodes: Vec<_> = nodes.iter().map(|(path, node)| (path.as_str(), node.clone())).collect();
    let fs = Arc::new(Mutex::new(fake::Fs::with(&nodes)));
    let (runtime, ftp) = fake_ftp(&fs, true);
    let remote = Arc::new(Remote::ftp(Arc::new(ftp)));
    let local = std::env::temp_dir().join(format!("komando-ftp-queued-{}", crate::model::new_id()));
    let progress: Vec<Arc<Progress>> = (0..9).map(|_| Arc::default()).collect();
    let requests = progress.iter().enumerate().map(|(id, progress)| {
        DownloadRequest { id, path: format!("/d{id}/file"), progress: progress.clone(), retry: Arc::default() }
    }).collect::<Vec<_>>();
    // The server answers nothing while this is held: the first eight files stay in flight.
    let server = fs.lock().unwrap();
    let (send, mut outcomes) = tokio::sync::mpsc::unbounded_channel();
    let (task_remote, task_local) = (remote.clone(), local.clone());
    let task = runtime.spawn(async move {
        let stream = task_remote.download_many(&task_local, requests);
        futures::pin_mut!(stream);
        while let Some(outcome) = stream.next().await {
            let _ = send.send(outcome);
        }
    });
    std::thread::sleep(Duration::from_millis(200));
    progress[8].cancel();
    let first = runtime.block_on(async { tokio::time::timeout(Duration::from_secs(5), outcomes.recv()).await });
    drop(server);
    let (id, result) = first.expect("the canceled file ends while the others still run").unwrap();
    assert_eq!(id, 8);
    assert_eq!(result.unwrap_err().kind, ErrorKind::Canceled);
    runtime.block_on(task).unwrap();
    let mut rest = vec![];
    while let Ok((id, result)) = outcomes.try_recv() {
        assert_eq!(std::fs::read(result.unwrap()).unwrap(), b"data");
        rest.push(id);
    }
    rest.sort();
    assert_eq!(rest, (0..8).collect::<Vec<_>>());
    std::fs::remove_dir_all(local).unwrap();
}

/// Uses the `KOMANDO_MANY_FILES_*` settings from `compat_sftp_many_selected_files`.
/// Latency is on the FTP control connection, with passive data on loopback.
#[test]
#[ignore = "selection download benchmark"]
fn ftp_many_selected_files() {
    use crate::sftp::{DownloadRequest, Remote};
    use fake::Node::{Dir, File};
    use futures::StreamExt as _;
    use std::sync::Arc;

    let ms = std::env::var("KOMANDO_MANY_FILES_LATENCY_MS").map_or(25, |value| value.parse::<u64>().unwrap());
    let count = std::env::var("KOMANDO_MANY_FILES_COUNT").map_or(5_000, |value| value.parse::<usize>().unwrap());
    let baseline = std::env::var_os("KOMANDO_MANY_FILES_BASELINE").is_some();
    let mut fs = fake::Fs::default();
    fs.nodes.insert("/files".into(), Dir);
    let len = |id| 1024 + id * 73 % (15 * 1024 + 1);
    let requests: Vec<_> = (0..count).map(|id| {
        let path = format!("/files/file{id:05}");
        fs.nodes.insert(path.clone(), File(vec![id as u8; len(id)]));
        DownloadRequest { id, path, progress: Arc::default(), retry: Arc::default() }
    }).collect();
    let port = fake::serve(Arc::new(Mutex::new(fs)));
    let proxy = (ms > 0).then(|| delay_proxy::DelayProxy::start(port, Duration::from_millis(ms), None));
    let (runtime, ftp) = fake_ftp_at(proxy.map_or(port, |p| p.port), true);
    let remote = Remote::ftp(Arc::new(ftp));
    let local = std::env::temp_dir().join(format!("komando-ftp-selection-{}", crate::model::new_id()));
    runtime.block_on(async {
        let start = Instant::now();
        let outcomes = if baseline {
            futures::future::join_all(requests.iter().map(|request| async {
                (request.id, remote.download(&request.path, &local, &request.progress).await)
            })).await
        } else {
            remote.download_many(&local, requests).collect::<Vec<_>>().await
        };
        eprintln!("[FTP {ms}ms control, baseline={baseline}] selected {count}: {:?}", start.elapsed());
        assert_eq!(outcomes.len(), count);
        for (id, result) in outcomes {
            let path = result.unwrap_or_else(|err| panic!("file {id}: {err}"));
            assert_eq!(std::fs::read(path).unwrap(), vec![id as u8; len(id)]);
        }
    });
    std::fs::remove_dir_all(local).unwrap();
}

/// Time both folder shapes with latency on the control connection. Passive data stays local.
#[test]
#[ignore = "folder download benchmark"]
fn ftp_folder_downloads() {
    use fake::Node::{Dir, File};
    use std::sync::Arc;

    let mut fs = fake::Fs::default();
    for (tree, mixed) in [("small", false), ("mixed", true)] {
        fs.nodes.insert(format!("/{tree}"), Dir);
        for d in 0..20 {
            let dir = format!("/{tree}/dir{d:02}");
            fs.nodes.insert(dir.clone(), Dir);
            fs.nodes.insert(format!("{dir}/nested"), Dir);
            for f in 0..50 {
                let i = d * 50 + f;
                fs.nodes.insert(format!("{dir}/nested/file{f:03}"), File(vec![i as u8; i * 37 % 8192]));
            }
        }
        if mixed {
            for i in 0..3 {
                fs.nodes.insert(format!("/{tree}/big{i}"), File(vec![i; 4 * 1024 * 1024]));
            }
        }
    }
    let fs = Arc::new(Mutex::new(fs));
    let port = fake::serve(fs.clone());
    let local = std::env::temp_dir().join(format!("komando-ftp-folders-{}", crate::model::new_id()));
    for ms in [0, 25, 100] {
        let proxy = (ms > 0).then(|| delay_proxy::DelayProxy::start(port, Duration::from_millis(ms), None));
        let (runtime, ftp) = fake_ftp_at(proxy.map_or(port, |p| p.port), true);
        for tree in ["small", "mixed"] {
            let remote = format!("/{tree}");
            let progress = Progress::default();
            let start = Instant::now();
            let saved = runtime.block_on(ftp.download(&remote, &local, &progress)).unwrap();
            eprintln!("[FTP {ms}ms control] {tree}: {:?}", start.elapsed());
            let mut size = 0;
            for (path, node) in &fs.lock().unwrap().nodes {
                if let Some(rel) = path.strip_prefix(&format!("{remote}/")) {
                    match node {
                        Dir => assert!(saved.join(rel).is_dir()),
                        File(bytes) => {
                            assert_eq!(&std::fs::read(saved.join(rel)).unwrap(), bytes);
                            size += bytes.len() as u64;
                        }
                        _ => unreachable!(),
                    }
                }
            }
            assert_eq!(progress.done.load(Ordering::Relaxed), size);
            assert_eq!(progress.total.load(Ordering::Relaxed), size);
        }
    }
    std::fs::remove_dir_all(local).unwrap();
}

/// Deleting never reaches through a link into what it points at: a link that can't be deleted
/// isn't emptied instead, and a link inside a deleted folder is deleted, not followed. With
/// MLSD too, which describes a link to a folder as a folder.
#[test]
fn deleting_never_reaches_through_a_link() {
    use fake::Node::{Dir, File, Link};
    for mlsd in [true, false] {
        let fs = std::sync::Arc::new(std::sync::Mutex::new(fake::Fs::with(&[
            ("/ro", Dir),
            ("/ro/data", Link("/target".into())),
            ("/target", Dir),
            ("/target/precious", File(b"keep".to_vec())),
            ("/trash", Dir),
            ("/trash/inner", Link("/other".into())),
            ("/trash/sub", Dir),
            ("/trash/sub/f", File(b"bye".to_vec())),
            ("/other", Dir),
            ("/other/precious", File(b"keep".to_vec())),
        ])));
        fs.lock().unwrap().read_only.push("/ro".into());
        let (runtime, ftp) = fake_ftp(&fs, mlsd);
        let refused = runtime.block_on(ftp.remove("/ro/data")).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::PermissionDenied, "mlsd {mlsd}: {}", refused.message);
        runtime.block_on(ftp.remove("/trash")).unwrap();
        let fs = fs.lock().unwrap();
        let left: Vec<&str> = fs.nodes.keys().map(String::as_str).collect();
        assert_eq!(left, ["/other", "/other/precious", "/ro", "/ro/data", "/target", "/target/precious"], "mlsd {mlsd}");
    }
}

/// Deleting a folder spreads over the connection pool, yet each folder is empty by the time it
/// is removed, and links are deleted, not followed, on every connection.
#[test]
fn deleting_a_deep_folder_leaves_nothing_of_it_and_nothing_else() {
    use fake::Node::{Dir, File, Link};
    for mlsd in [true, false] {
        let mut fs = fake::Fs::with(&[
            ("/keep", Dir),
            ("/keep/precious", File(b"keep".to_vec())),
            ("/trash", Dir),
        ]);
        for a in 0..12 {
            fs.nodes.insert(format!("/trash/{a}"), Dir);
            fs.nodes.insert(format!("/trash/{a}/up"), Link("/keep".into()));
            for b in 0..3 {
                let dir = format!("/trash/{a}/{b}/deep");
                fs.nodes.insert(format!("/trash/{a}/{b}"), Dir);
                fs.nodes.insert(dir.clone(), Dir);
                for f in 0..40 {
                    fs.nodes.insert(format!("{dir}/file{f}"), File(vec![1]));
                }
            }
        }
        let fs = std::sync::Arc::new(std::sync::Mutex::new(fs));
        let (runtime, ftp) = fake_ftp(&fs, mlsd);
        runtime.block_on(ftp.remove("/trash")).unwrap();
        let fs = fs.lock().unwrap();
        let left: Vec<&str> = fs.nodes.keys().map(String::as_str).collect();
        assert_eq!(left, ["/keep", "/keep/precious"], "mlsd {mlsd}");
    }
}

/// A file that can't be deleted ends the delete with the server's reason for it, and every
/// folder leading to it stays.
#[test]
fn a_file_that_cannot_be_deleted_ends_a_folder_delete() {
    use fake::Node::{Dir, File};
    let mut fs = fake::Fs::with(&[("/trash", Dir), ("/trash/a", Dir), ("/trash/ro", Dir), ("/trash/ro/stuck", File(vec![1]))]);
    for f in 0..40 {
        fs.nodes.insert(format!("/trash/a/file{f}"), File(vec![1]));
    }
    fs.read_only.push("/trash/ro".into());
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fs));
    let (runtime, ftp) = fake_ftp(&fs, true);
    let refused = runtime.block_on(ftp.remove("/trash")).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::PermissionDenied, "{}", refused.message);
    assert!(refused.message.contains("/trash/ro/stuck"), "{}", refused.message);
    let nodes = &fs.lock().unwrap().nodes;
    assert!(["/trash", "/trash/ro", "/trash/ro/stuck"].iter().all(|path| nodes.contains_key(*path)));
}

/// Time deleting folders with latency on the control connection. `KOMANDO_FTP_DELETE_MS` sets
/// it, one way.
#[test]
#[ignore = "folder delete benchmark"]
fn ftp_folder_delete() {
    use fake::Node::{Dir, File};
    let ms = std::env::var("KOMANDO_FTP_DELETE_MS").map_or(10, |value| value.parse::<u64>().unwrap());
    let mut fs = fake::Fs::default();
    for (tree, dirs, files) in [("few", 1, 5), ("many", 20, 15), ("flat", 1, 300)] {
        fs.nodes.insert(format!("/{tree}"), Dir);
        for d in 0..dirs {
            fs.nodes.insert(format!("/{tree}/dir{d}"), Dir);
            for f in 0..files {
                fs.nodes.insert(format!("/{tree}/dir{d}/file{f}"), File(vec![1; 100]));
            }
        }
    }
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fs));
    let port = fake::serve(fs.clone());
    let proxy = delay_proxy::DelayProxy::start(port, Duration::from_millis(ms), None);
    for tree in ["few", "many", "flat"] {
        // A connection of its own each, so none finds the pool already filled.
        let (runtime, ftp) = fake_ftp_at(proxy.port, true);
        let start = Instant::now();
        runtime.block_on(ftp.remove(&format!("/{tree}"))).unwrap();
        eprintln!("[FTP delete {ms}ms one-way] {tree}: {:?}", start.elapsed());
    }
    assert!(fs.lock().unwrap().nodes.is_empty());
}

/// FTP takes the items of a job in turn: one that fails leaves the rest alone.
#[test]
fn a_job_on_the_server_stops_at_the_item_that_fails() {
    use crate::sftp::{Remote, ServerOp};
    use fake::Node::{Dir, File};
    let mut fs = fake::Fs::with(&[("/a", File(vec![])), ("/b", File(vec![])), ("/kept", Dir), ("/kept/c", File(vec![])), ("/d", File(vec![]))]);
    fs.read_only.push("/kept".into());
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fs));
    let (runtime, ftp) = fake_ftp(&fs, true);
    let remote = Remote::ftp(std::sync::Arc::new(ftp));
    let items = ["/a", "/b", "/kept/c", "/d"].map(|path| (path.to_string(), None));
    let (progress, finished) = (Progress::default(), std::sync::Mutex::default());
    assert!(runtime.block_on(remote.run_on_server(ServerOp::Delete, &items, false, &progress, &finished)).is_err());
    assert_eq!(finished.into_inner().unwrap(), [0, 1].into());
    assert_eq!(fs.lock().unwrap().nodes.keys().collect::<Vec<_>>(), ["/d", "/kept", "/kept/c"]);
}

/// A link whose name holds " -> " is still a link: LIST cuts its name short there, so it
/// can't be found by name alone, and MLSD calls it a folder.
#[test]
fn a_link_named_with_an_arrow_is_still_a_link() {
    use fake::Node::{Dir, File, Link};
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fake::Fs::with(&[
        ("/trash", Dir),
        ("/trash/x -> y", Link("/other".into())),
        ("/other", Dir),
        ("/other/precious", File(b"keep".to_vec())),
    ])));
    let (runtime, ftp) = fake_ftp(&fs, true);
    runtime.block_on(ftp.remove("/trash")).unwrap();
    let fs = fs.lock().unwrap();
    let left: Vec<&str> = fs.nodes.keys().map(String::as_str).collect();
    assert_eq!(left, ["/other", "/other/precious"]);
}

/// A transfer cut short takes its connection with it: the server's reply to it would
/// otherwise be read as the answer to the next command.
#[test]
fn a_canceled_download_leaves_no_reply_behind() {
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fake::Fs::with(&[("/file", fake::Node::File(b"some bytes".to_vec()))])));
    let (runtime, ftp) = fake_ftp(&fs, false);
    let local = std::env::temp_dir().join(format!("komando-ftp-cancel-{}", crate::model::new_id()));
    let canceled = Progress::default();
    canceled.cancel.store(true, Ordering::Relaxed);
    let err = runtime.block_on(ftp.download("/file", &local, &canceled)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Canceled);
    let listing = runtime.block_on(ftp.list("/")).unwrap();
    assert_eq!(listing.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["file"]);
    let saved = runtime.block_on(ftp.download("/file", &local, &Progress::default())).unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), b"some bytes");
    let _ = std::fs::remove_dir_all(&local);
}

#[test]
fn retrying_ftp_transfers_only_the_remaining_bytes_and_overlap() {
    for mlsd in [true, false] {
        let bytes: Vec<_> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
        let cut = 192 * 1024;
        let overlap = 8 * 1024;
        let fs = std::sync::Arc::new(Mutex::new(fake::Fs::with(&[("/file", fake::Node::File(bytes.clone()))])));
        fs.lock().unwrap().interrupt = Some(cut);
        let (runtime, ftp) = fake_ftp(&fs, mlsd);
        let remote = crate::sftp::Remote::ftp(std::sync::Arc::new(ftp));
        let retry = crate::sftp::DownloadRetry::default();
        let local = std::env::temp_dir().join(format!("komando-ftp-resume-{}", crate::model::new_id()));
        let partial = super::super::partial_path(&local.join("file"));
        let progress = Progress::default();
        runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry)).unwrap_err();
        assert_eq!(std::fs::read(&partial).unwrap(), bytes[..cut]);
        assert!(!local.join("file").exists());
        let saved = runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry)).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), bytes);
        assert!(!partial.exists());
        assert_eq!(progress.done.load(Ordering::Relaxed) as usize, bytes.len() - cut);
        assert_eq!(progress.completed() as usize, bytes.len());
        let transfers = &fs.lock().unwrap().downloads;
        assert_eq!(transfers.as_slice(), [(0, cut), (cut - overlap, bytes.len() - cut + overlap)]);
        eprintln!("FTP (MLST={mlsd}): retry payload {} -> {} bytes", bytes.len(), transfers[1].1);
        std::fs::remove_dir_all(&local).unwrap();
    }
}

#[test]
fn a_selection_file_cut_off_resumes_on_retry() {
    use futures::StreamExt as _;
    use std::sync::Arc;

    let bytes: Vec<_> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
    let cut = 192 * 1024;
    let fs = Arc::new(Mutex::new(fake::Fs::with(&[
        ("/a", fake::Node::File(bytes.clone())),
        ("/b", fake::Node::File(b"small".to_vec())),
    ])));
    fs.lock().unwrap().interrupt = Some(cut);
    let (runtime, ftp) = fake_ftp(&fs, true);
    let remote = crate::sftp::Remote::ftp(Arc::new(ftp));
    let local = std::env::temp_dir().join(format!("komando-ftp-selection-resume-{}", crate::model::new_id()));
    let (progress, retry) = (Arc::new(Progress::default()), Arc::new(crate::sftp::DownloadRetry::default()));
    let requests = vec![
        crate::sftp::DownloadRequest { id: 0, path: "/a".into(), progress: progress.clone(), retry: retry.clone() },
        crate::sftp::DownloadRequest { id: 1, path: "/b".into(), progress: Arc::default(), retry: Arc::default() },
    ];
    let mut outcomes = runtime.block_on(remote.download_many(&local, requests).collect::<Vec<_>>());
    outcomes.sort_by_key(|(id, _)| *id);
    assert_eq!(outcomes[0].1.as_ref().unwrap_err().kind, ErrorKind::Connection);
    assert_eq!(std::fs::read(outcomes[1].1.as_ref().unwrap()).unwrap(), b"small");
    // The Transfers panel retries a failed file on its own, with the same retry state.
    let saved = runtime.block_on(remote.download_with_retry("/a", &local, &progress, &retry)).unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    let first_byte = fs.lock().unwrap().downloads.last().unwrap().0;
    assert!(first_byte > 0, "the retry fetched the whole file again");
    std::fs::remove_dir_all(&local).unwrap();
}

#[test]
fn ftp_retry_restarts_if_the_revision_or_restart_behavior_changed() {
    use fake::Restart;
    for (restart, changed, mlsd) in [
        (Restart::Refused, false, true),
        (Restart::Ignored, false, true),
        (Restart::Supported, true, true),
        (Restart::Supported, true, false),
    ] {
        // Even when the overlap matches because the file was all zeroes, the wrong RETR
        // length must trigger a clean restart before the file can be published.
        let mut bytes = vec![0; 128 * 1024];
        let cut = 96 * 1024;
        bytes[cut..].fill(42);
        let fs = std::sync::Arc::new(Mutex::new(fake::Fs::with(&[("/file", fake::Node::File(bytes.clone()))])));
        fs.lock().unwrap().interrupt = Some(cut);
        let (runtime, ftp) = fake_ftp(&fs, mlsd);
        let remote = crate::sftp::Remote::ftp(std::sync::Arc::new(ftp));
        let retry = crate::sftp::DownloadRetry::default();
        let local = std::env::temp_dir().join(format!("komando-ftp-restart-{}", crate::model::new_id()));
        let progress = Progress::default();
        runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry)).unwrap_err();
        {
            let mut fs = fs.lock().unwrap();
            fs.restart = restart;
            if changed {
                // Same size, same displayed second, and identical at the old boundary.
                fs.modified = "20240102030405.124";
                bytes[0] = 9;
                fs.nodes.insert("/file".into(), fake::Node::File(bytes.clone()));
            }
        }
        let saved = runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry)).unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), bytes);
        assert_eq!(progress.done.load(Ordering::Relaxed) as usize, bytes.len());
        assert_eq!(fs.lock().unwrap().downloads.last(), Some(&(0, bytes.len())));
        std::fs::remove_dir_all(&local).unwrap();
    }
}

#[test]
fn an_interrupted_ftp_restart_keeps_the_last_confirmed_prefix() {
    let cut = 96 * 1024;
    let mut bytes = vec![0; 128 * 1024];
    bytes[cut..].fill(42);
    let fs = std::sync::Arc::new(Mutex::new(fake::Fs::with(&[("/file", fake::Node::File(bytes.clone()))])));
    fs.lock().unwrap().interrupt = Some(cut);
    let (runtime, ftp) = fake_ftp(&fs, true);
    let remote = crate::sftp::Remote::ftp(std::sync::Arc::new(ftp));
    let retry = crate::sftp::DownloadRetry::default();
    let local = std::env::temp_dir().join(format!("komando-ftp-rollback-{}", crate::model::new_id()));
    let partial = super::super::partial_path(&local.join("file"));
    let progress = Progress::default();
    let attempt = || runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry));
    attempt().unwrap_err();
    {
        let mut fs = fs.lock().unwrap();
        fs.restart = fake::Restart::Ignored;
        // The overlap matches, and the connection drops before we can detect the wrong
        // length. None of the unconfirmed bytes may be used on the next attempt.
        fs.interrupt = Some(16 * 1024);
    }
    attempt().unwrap_err();
    assert_eq!(std::fs::read(&partial).unwrap(), bytes[..cut]);
    fs.lock().unwrap().restart = fake::Restart::Supported;
    let saved = attempt().unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), bytes);
    assert_eq!(progress.done.load(Ordering::Relaxed) as usize, bytes.len() - cut);
    std::fs::remove_dir_all(&local).unwrap();
}

#[test]
fn canceling_or_dismissing_a_failed_ftp_download_cleans_up_its_partial() {
    let bytes = vec![7; 128 * 1024];
    let fs = std::sync::Arc::new(Mutex::new(fake::Fs::with(&[("/file", fake::Node::File(bytes))])));
    let (runtime, ftp) = fake_ftp(&fs, true);
    let remote = crate::sftp::Remote::ftp(std::sync::Arc::new(ftp));
    let local = std::env::temp_dir().join(format!("komando-ftp-cleanup-{}", crate::model::new_id()));
    let partial = super::super::partial_path(&local.join("file"));
    for cancel in [true, false] {
        let retry = crate::sftp::DownloadRetry::default();
        let progress = Progress::default();
        fs.lock().unwrap().interrupt = Some(64 * 1024);
        runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry)).unwrap_err();
        assert!(partial.exists());
        if cancel {
            progress.cancel.store(true, Ordering::Relaxed);
            let err = runtime.block_on(remote.download_with_retry("/file", &local, &progress, &retry)).unwrap_err();
            assert_eq!(err.kind, ErrorKind::Canceled);
            assert!(!partial.exists());
        } else {
            drop(retry);
            let deadline = Instant::now() + Duration::from_secs(2);
            while partial.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!partial.exists());
        }
    }
    std::fs::remove_dir_all(&local).unwrap();
}

/// A hidden symlink that MLSD describes as `type=dir` while LIST omits dotfiles must never be
/// entered during recursive deletion.
#[test]
fn deleting_never_enters_a_hidden_symlink_omitted_from_list() {
    use fake::Node::{Dir, File, Link};
    let fs = std::sync::Arc::new(Mutex::new(fake::Fs::with(&[
        ("/trash", Dir),
        ("/trash/.secret", Link("/target".into())),
        ("/target", Dir),
        ("/target/precious", File(b"keep".to_vec())),
    ])));
    fs.lock().unwrap().hide_dotfiles_in_list = true;
    let (runtime, ftp) = fake_ftp(&fs, true);
    runtime.block_on(ftp.remove("/trash")).unwrap();
    let fs = fs.lock().unwrap();
    let left: Vec<&str> = fs.nodes.keys().map(String::as_str).collect();
    assert_eq!(left, ["/target", "/target/precious"]);
}

#[test]
fn reply_text_handles_multibyte_utf8_continuations_without_panicking() {
    let reply = suppaftp::types::Response::new(suppaftp::Status::Ready, b"220-Welcome\r\n1\xe2\x82\xac\r\n220 Ready\r\n".to_vec());
    assert_eq!(reply_text(&reply), "Welcome 1€ Ready");
}

#[test]
fn mark_links_handles_normal_arrow_names_and_unparseable_link_lines() {
    let lines = vec![
        "-rw-r--r-- 1 1000 1000 42 Jan 02 03:04 regular.txt".to_string(),
        "drwxr-xr-x 2 1000 1000 4096 Jan 02 03:04 sub".to_string(),
        "lrwxrwxrwx 1 1000 1000 6 Jan 02 03:04 plain_link -> target".to_string(),
        "lrwxrwxrwx 1 1000 1000 14 Jan 02 03:04 a -> b -> target".to_string(),
        "l? nonstandard weird_link -> /somewhere".to_string(),
    ];
    let mut raws = vec![
        Raw::unknown("regular.txt", Seen::File),
        Raw::unknown("sub", Seen::Dir),
        Raw::unknown("plain_link", Seen::Dir),
        Raw::unknown("a -> b", Seen::Dir),
        Raw::unknown("weird_link", Seen::Dir),
    ];
    let dirs = mark_links(&mut raws, &lines);
    assert!(dirs.contains("sub"));
    assert_eq!(dirs.len(), 1);
    assert_eq!(raws[0].seen, Seen::File);
    assert_eq!(raws[1].seen, Seen::Dir);
    assert_eq!(raws[2].seen, Seen::Link);
    assert_eq!(raws[3].seen, Seen::Link);
    assert_eq!(raws[4].seen, Seen::Link);
}

/// The parser drops the spaces a name starts with and cuts one ending in " ->" short: such a
/// link must still be found, or downloading its folder follows it, for ever when it points up.
#[test]
fn mark_links_finds_links_whose_name_the_parser_changes() {
    let lines = [
        "lrwxrwxrwx 1 1000 1000 2 Jan 02 03:04  spaced -> ..".to_string(),
        "lrwxrwxrwx 1 1000 1000 2 Jan 02 03:04 \u{3000}wide -> ..".to_string(),
        "lrwxrwxrwx 1 1000 1000 2 Jan 02 03:04 arrow -> -> ..".to_string(),
        "lrwxrwxrwx 1 1000 1000 2 Jan 02 03:04 trailing  -> ..".to_string(),
        "lrwxrwxrwx 1 1000 1000 2 Jan 02 03:04 plain -> ..".to_string(),
    ];
    for name in [" spaced", "\u{3000}wide", "arrow ->", "trailing ", "plain"] {
        let mut raws = [Raw::unknown(name, Seen::Dir)];
        mark_links(&mut raws, &lines);
        assert_eq!(raws[0].seen, Seen::Link, "{name:?}");
    }
    let mut raws = [Raw::unknown("other", Seen::Dir)];
    mark_links(&mut raws, &lines);
    assert_eq!(raws[0].seen, Seen::Dir);
}
