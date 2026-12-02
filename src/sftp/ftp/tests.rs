use super::*;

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
        let features = Features::ask(&mut stream).await;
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
        assert!(!ftp.exists(&join(&work, ".again.bin.komando-part")).await.unwrap());

        ftp.remove(&work).await.unwrap();
        assert!(!ftp.exists(&work).await.unwrap());
        let _ = std::fs::remove_dir_all(&local);
    });
}
