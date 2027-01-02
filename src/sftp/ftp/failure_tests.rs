use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use super::*;

#[path = "../../../tests/support/fault_proxy.rs"]
mod fault_proxy;
use fault_proxy::FaultProxy;

const PAYLOAD: &[u8] = b"Some bytes before the FTP data connection closes.";

async fn serve(control: TcpListener, data: TcpListener, passive_port: u16) {
    let data = Arc::new(data);
    let mut connections = JoinSet::new();
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    loop {
        tokio::select! {
            connected = control.accept() => {
                let (socket, _) = connected.unwrap();
                connections.spawn(control_connection(socket, data.clone(), passive_port, first.clone()));
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

async fn control_connection(
    socket: TcpStream,
    data: Arc<TcpListener>,
    passive_port: u16,
    first: Arc<std::sync::atomic::AtomicBool>,
) -> std::io::Result<()> {
    let mut socket = BufReader::new(socket);
    socket.write_all(b"220 Ready\r\n").await?;
    let mut line = String::new();
    while socket.read_line(&mut line).await? != 0 {
        let response = match line.split_whitespace().next().unwrap_or_default() {
            "USER" => "331 Password please".into(),
            "PASS" => "230 Welcome".into(),
            "TYPE" => "200 Binary".into(),
            "PWD" => "257 \"/\"".into(),
            "MLST" => format!("250-Listing\r\n type=file;size={}; /file\r\n250 End", PAYLOAD.len()),
            "PASV" => format!("227 Passive Mode (127,0,0,1,{},{})", passive_port >> 8, passive_port & 255),
            "RETR" => {
                socket.write_all(b"150 Opening data connection\r\n").await?;
                let (mut data, _) = data.accept().await?;
                if first.swap(false, Ordering::Relaxed) {
                    data.write_all(&PAYLOAD[..1]).await?;
                    // This server never sends another byte on the first transfer. It sends a
                    // 426 on losing the data connection while the control socket stays up.
                    let _ = data.read(&mut [0]).await;
                    "426 Data connection closed".into()
                } else {
                    data.write_all(PAYLOAD).await?;
                    data.shutdown().await?;
                    "226 Done".into()
                }
            }
            _ => "502 Unsupported".into(),
        };
        socket.write_all(format!("{response}\r\n").as_bytes()).await?;
        line.clear();
    }
    Ok(())
}

#[tokio::test]
async fn a_stalled_or_dropped_ftp_download_releases_the_connection_for_retry() {
    for stall in [true, false] {
        let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = FaultProxy::start(data.local_addr().unwrap().port()).await;
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server =
            Server { address: "127.0.0.1".into(), port: control.local_addr().unwrap().port(), tls: None };
        let server_task = tokio::spawn(serve(control, data, proxy.port));
        let mut stream = connect(&server).await.unwrap();
        let features = Features { mlsd: true, utf8: false };
        let login = Login { user: "alice".into(), password: Zeroizing::new("secret".into()) };
        sign_in(&mut stream, &login, &features).await.unwrap();
        let ftp = Arc::new(Ftp::new(server, login, features, stream).await);
        let local = std::env::temp_dir().join(format!("komando-ftp-fault-{}", crate::model::new_id()));
        let progress = Arc::new(Progress::default());
        let attempt = {
            let (ftp, local, progress) = (ftp.clone(), local.clone(), progress.clone());
            tokio::spawn(async move { ftp.download("/file", &local, &progress).await })
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            while progress.done.load(Ordering::Relaxed) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        let started = Instant::now();
        let err = if stall {
            proxy.pause();
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(35)).await;
            assert!(!attempt.is_finished(), "the data is allowed more than the command timeout");
            tokio::time::advance(Duration::from_secs(26)).await;
            let error = attempt.await.unwrap().unwrap_err();
            tokio::time::resume();
            eprintln!("FTP stalled after 60 simulated seconds of data inactivity");
            error
        } else {
            proxy.drop_connections();
            let error =
                tokio::time::timeout(Duration::from_secs(3), attempt).await.unwrap().unwrap().unwrap_err();
            eprintln!("FTP data connection drop detected in {:?}", started.elapsed());
            error
        };
        assert_eq!(err.kind, ErrorKind::Connection, "{err}");
        assert_eq!(err.message.starts_with("Download stalled"), stall, "{err}");
        assert_eq!(
            ftp.open.load(Ordering::Relaxed),
            0,
            "the failed transfer's control connection was discarded"
        );
        assert!(std::fs::read_dir(&local).unwrap().next().is_none());
        proxy.resume();
        let saved = ftp.download("/file", &local, &Progress::default()).await.unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), PAYLOAD);
        std::fs::remove_dir_all(local).unwrap();
        server_task.abort();
    }
}

/// A connection lost after the sign-in was reported as the server refusing binary transfers,
/// which isn't retried.
#[tokio::test]
async fn a_connection_lost_while_setting_up_is_not_a_refusal() {
    for answer in [None, Some("504 Not here\r\n")] {
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Server { address: "127.0.0.1".into(), port: control.local_addr().unwrap().port(), tls: None };
        let server_task = tokio::spawn(async move {
            let mut socket = BufReader::new(control.accept().await.unwrap().0);
            socket.write_all(b"220 Ready\r\n").await.unwrap();
            for reply in [Some("331 Password please\r\n"), Some("230 Welcome\r\n"), answer] {
                socket.read_line(&mut String::new()).await.unwrap();
                let Some(reply) = reply else { return };
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let mut stream = connect(&server).await.unwrap();
        let login = Login { user: "alice".into(), password: Zeroizing::new("secret".into()) };
        let refusal = sign_in(&mut stream, &login, &Features::default()).await.unwrap_err();
        match answer {
            None => assert!(matches!(refusal, Refusal::Unreachable(_)), "{refusal:?}"),
            Some(_) => assert!(matches!(refusal, Refusal::Other(_)), "{refusal:?}"),
        }
        server_task.await.unwrap();
    }
}

#[test]
fn ftp_data_failures_are_transient_but_authentication_and_storage_failures_are_permanent() {
    for (status, retryable) in [
        (Status::NotAvailable, true),
        (Status::CannotOpenDataConnection, true),
        (Status::TransferAborted, true),
        (Status::NotLoggedIn, false),
        (Status::ExceededStorage, false),
        (Status::FileUnavailable, false),
    ] {
        let reply = suppaftp::types::Response::new(status, format!("{status}\r\n").into_bytes());
        assert_eq!(reply_error(&reply).kind == ErrorKind::Connection, retryable, "{status}");
    }
    let handshake_drop = ftp_error(FtpError::SecureError("tls handshake eof".into()));
    assert_eq!(handshake_drop.kind, ErrorKind::Connection);
    assert_eq!(ftp_error(FtpError::DataConnectionAlreadyOpen).kind, ErrorKind::Connection);
    let invalid_certificate =
        ftp_error(FtpError::SecureError("invalid peer certificate: UnknownIssuer".into()));
    assert_eq!(invalid_certificate.kind, ErrorKind::Other);
}

#[tokio::test]
async fn a_failed_control_connection_does_not_reduce_the_pool_capacity() {
    let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server =
        Server { address: "127.0.0.1".into(), port: control.local_addr().unwrap().port(), tls: None };
    let server_task = tokio::spawn(async move {
        let (socket, _) = control.accept().await.unwrap();
        drop(control);
        let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
        control_connection(socket, Arc::new(data), 0, Arc::default()).await.unwrap();
    });
    let mut stream = connect(&server).await.unwrap();
    let features = Features { mlsd: true, utf8: false };
    let login = Login { user: "alice".into(), password: Zeroizing::new("secret".into()) };
    sign_in(&mut stream, &login, &features).await.unwrap();
    let ftp = Ftp::new(server, login, features, stream).await;
    let _connection = ftp.conn().await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(3), ftp.conn()).await.unwrap().err().unwrap();
    assert_eq!(error.kind, ErrorKind::Connection, "{error}");
    assert_eq!(ftp.permits.available_permits(), MAX_CONNECTIONS - 1);
    server_task.abort();
}

/// A large folder on a slow link takes longer than a command may take to be answered, and arrives
/// all the same as long as it keeps coming.
#[tokio::test]
async fn a_listing_may_take_long_while_it_keeps_coming() {
    for stalls in [false, true] {
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Server { address: "127.0.0.1".into(), port: control.local_addr().unwrap().port(), tls: None };
        let server_task = tokio::spawn(async move {
            let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = data.local_addr().unwrap().port();
            let mut socket = BufReader::new(control.accept().await.unwrap().0);
            socket.write_all(b"220 Ready\r\n").await.unwrap();
            let mut line = String::new();
            while socket.read_line(&mut line).await.unwrap_or(0) != 0 {
                let response = match line.split_whitespace().next().unwrap_or_default() {
                    "USER" => "331 Password please".into(),
                    "PASS" => "230 Welcome".into(),
                    "TYPE" => "200 Binary".into(),
                    "CWD" => "250 There".into(),
                    "PWD" => "257 \"/\"".into(),
                    "PASV" => format!("227 Passive Mode (127,0,0,1,{},{})", port >> 8, port & 255),
                    "MLSD" => {
                        socket.write_all(b"150 Here it comes\r\n").await.unwrap();
                        let (mut data, _) = data.accept().await.unwrap();
                        for i in 0..8 {
                            tokio::time::sleep(Duration::from_secs(if stalls && i == 4 { 100 } else { 10 })).await;
                            let _ = data.write_all(format!("type=file;size=1; file{i}\r\n").as_bytes()).await;
                        }
                        "226 Done".into()
                    }
                    _ => "502 Unsupported".into(),
                };
                let _ = socket.write_all(format!("{response}\r\n").as_bytes()).await;
                line.clear();
            }
        });
        let mut stream = connect(&server).await.unwrap();
        let features = Features { mlsd: true, utf8: false };
        let login = Login { user: "alice".into(), password: Zeroizing::new("secret".into()) };
        sign_in(&mut stream, &login, &features).await.unwrap();
        let ftp = Ftp::new(server, login, features, stream).await;
        tokio::time::pause();
        let listed = ftp.list("/").await;
        tokio::time::resume();
        if stalls {
            assert_eq!(listed.unwrap_err().message, "The server stopped responding");
        } else {
            assert_eq!(listed.unwrap().entries.len(), 8);
        }
        server_task.abort();
    }
}

/// A listing without an end was collected until the time ran out, however much came.
#[tokio::test]
async fn a_listing_without_an_end_stops_at_the_limit() {
    let lines = |text: &'static str, max_lines, max_bytes| async move { read_listing(text.as_bytes(), max_lines, max_bytes).await };
    assert_eq!(lines("a\r\n\r\nb\nc", 3, 9).await.unwrap(), ["a", "b", "c"]);
    for too_large in [lines("a\nb\nc", 2, 100).await, lines("abcdefghij", 10, 9).await] {
        assert_eq!(ftp_error(too_large.unwrap_err()).message, "This folder has too many items to list");
    }
    let endless = BufReader::new(tokio::io::repeat(b'\n'));
    assert!(tokio::time::timeout(Duration::from_secs(20), read_listing(endless, 10, 1024 * 1024)).await.unwrap().is_err());
}
