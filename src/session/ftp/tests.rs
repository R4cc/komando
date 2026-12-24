use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use super::*;
use crate::session::{GridSize, new_term, scrollback_text};

/// A plain FTP server that knows one account, alice with "secret", and answers what signing in
/// takes. Each connection is served on a thread of its own; every command is recorded.
fn fake_server() -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let log = seen.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(socket) = socket else { return };
            let log = log.clone();
            std::thread::spawn(move || serve(socket, &log));
        }
    });
    (port, seen)
}

fn serve(mut socket: TcpStream, log: &std::sync::Mutex<Vec<String>>) {
    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    socket.write_all(b"220 Fake FTP ready\r\n").unwrap();
    let mut reader = BufReader::new(socket.try_clone().unwrap());
    let mut user = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_string();
        log.lock().unwrap().push(line.clone());
        let (command, argument) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let reply: &[u8] = match command {
            "FEAT" => b"211-Features:\r\n UTF8\r\n211 End\r\n",
            "OPTS" => b"200 UTF8 on\r\n",
            "USER" => {
                user = argument.to_string();
                b"331 Password, please\r\n"
            }
            "PASS" if user == "alice" && argument == "secret" => b"230 Signed in\r\n",
            "PASS" if user == "anonymous" => b"230 Welcome, guest\r\n",
            "PASS" => b"530 Login incorrect.\r\n",
            "TYPE" => b"200 Binary\r\n",
            "PWD" => b"257 \"/home/alice\" is the current directory\r\n",
            "QUIT" => b"221 Bye\r\n",
            _ => b"502 Not here\r\n",
        };
        if socket.write_all(reply).is_err() {
            return;
        }
    }
}

/// Answer the Session's questions in turn, and collect what it asks to remember, until it
/// says it is connected (or has given up).
fn run_until_settled(
    events: &mut futures::channel::mpsc::UnboundedReceiver<SessionEvent>,
    answers: &mut Vec<(&str, bool)>,
    asked: &mut Vec<(String, Option<String>)>,
    remembered: &mut Vec<String>,
) -> Status {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "the session didn't settle; asked {asked:?}");
        match events.try_recv() {
            Ok(SessionEvent::Status(status @ (Status::Connected | Status::Disconnected(_)))) => return status,
            Ok(SessionEvent::Prompt(Prompt::Input { label, error, reply, .. })) => {
                asked.push((label, error));
                let (value, remember) = answers.remove(0);
                let _ = reply.send(Some(super::super::Answer { value: Zeroizing::new(value.into()), remember }));
            }
            Ok(SessionEvent::Remember { what: Remembered::User(user), .. }) => remembered.push(format!("user {user}")),
            Ok(SessionEvent::Remember { what: Remembered::Password(password), .. }) => remembered.push(format!("password {}", *password)),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn target(port: u16) -> Target {
    Target {
        name: "nas".into(),
        address: "127.0.0.1".into(),
        port,
        tls: false,
        user: None,
        password: None,
        certificates: std::env::temp_dir().join(format!("komando-ftp-certs-{}", crate::model::new_id())),
        skips_jump_hosts: true,
        save_password: true,
    }
}

/// Nothing saved: the user name and password are asked; a refused sign-in asks both again,
/// saying why, on a new connection; what was typed with Remember ticked is remembered once it
/// signed in; and the browser gets the server, in the folder it signed in to.
#[test]
fn a_session_asks_signs_in_and_hands_the_browser_its_server() {
    let (port, seen) = fake_server();
    let (tx, mut events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    let size = GridSize { cols: 80, rows: 10, cell_width: 8, cell_height: 16 };
    let term = new_term(size, 100, proxy.clone());
    let sink = spawn(target(port), term.clone(), proxy);

    let mut answers = vec![("alice", true), ("wrong", true), ("alice", true), ("secret", true)];
    let (mut asked, mut remembered) = (vec![], vec![]);
    let status = run_until_settled(&mut events, &mut answers, &mut asked, &mut remembered);
    let log = scrollback_text(&*term.lock());
    assert_eq!(status, Status::Connected, "{log}");
    let labels: Vec<&str> = asked.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        ["User name for 127.0.0.1", "Password for alice@127.0.0.1", "User name for 127.0.0.1", "Password for alice@127.0.0.1"]
    );
    assert_eq!(asked[2].1.as_deref(), Some("The server refused the sign-in: Login incorrect."), "the second ask says why");
    assert_eq!(remembered, ["user alice", "password secret"], "only what signed in is remembered");

    let remote = futures::executor::block_on(sink.open_sftp().unwrap()).unwrap().unwrap();
    assert_eq!(remote.home, "/home/alice");
    let commands = seen.lock().unwrap().clone();
    assert!(commands.contains(&"TYPE I".to_string()), "{commands:?}");
    assert!(commands.contains(&"OPTS UTF8 ON".to_string()), "{commands:?}");
    assert_eq!(commands.iter().filter(|c| c.starts_with("USER")).count(), 2);

    sink.close();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "not closed");
        match events.try_recv() {
            Ok(SessionEvent::Status(Status::Disconnected(reason))) => {
                assert_eq!(reason, CLOSED_BY_USER);
                break;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// A saved user and password sign in without a word; the anonymous user needs no password.
#[test]
fn saved_and_anonymous_sign_ins_ask_nothing() {
    let (port, seen) = fake_server();
    for (user, password) in [("alice", Some("secret")), ("anonymous", None)] {
        let (tx, mut events) = futures::channel::mpsc::unbounded();
        let proxy = EventProxy::new(tx);
        let term = new_term(GridSize { cols: 80, rows: 10, cell_width: 8, cell_height: 16 }, 100, proxy.clone());
        let target = Target { user: Some(user.into()), password: password.map(|p| Zeroizing::new(p.into())), ..target(port) };
        let sink = spawn(target, term, proxy);
        let (mut asked, mut remembered) = (vec![], vec![]);
        let status = run_until_settled(&mut events, &mut vec![], &mut asked, &mut remembered);
        assert_eq!(status, Status::Connected, "{user}");
        assert!(asked.is_empty() && remembered.is_empty(), "{user}: {asked:?} {remembered:?}");
        sink.close();
    }
    let commands = seen.lock().unwrap().clone();
    assert!(commands.contains(&"PASS anonymous@".to_string()), "{commands:?}");
}

/// A server that wants TLS for the session but doesn't offer it is refused before anything
/// is sent, saying how to connect anyway.
#[test]
fn a_server_without_tls_is_refused_when_tls_is_required() {
    let (port, seen) = fake_server();
    let (tx, mut events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    let term = new_term(GridSize { cols: 80, rows: 10, cell_width: 8, cell_height: 16 }, 100, proxy.clone());
    let _sink = spawn(Target { tls: true, ..target(port) }, term, proxy);
    let status = run_until_settled(&mut events, &mut vec![], &mut vec![], &mut vec![]);
    let Status::Disconnected(reason) = status else { panic!("{status:?}") };
    assert!(reason.contains("doesn't offer TLS") && reason.contains("Require TLS"), "{reason}");
    let commands = seen.lock().unwrap().clone();
    assert!(!commands.iter().any(|c| c.starts_with("USER") || c.starts_with("PASS")), "nothing sent in the clear: {commands:?}");
}
