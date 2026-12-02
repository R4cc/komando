use std::io;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufStream};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::{self, HandshakeKind, ServerConfig};

use super::*;

#[path = "../../../../tests/support/delay_proxy.rs"]
pub(super) mod delay_proxy;

// A localhost certificate and key generated with OpenSSL for this fixture.
const CERT: &str = "MIIBoDCCAUagAwIBAgIUUdz6NJPUkh65ToeGi8e+SWD9bHYwCgYIKoZIzj0EAwIwHDEaMBgGA1UEAwwRa29tYW5kby10ZXN0LWZ0cHMwIBcNMjYxMjAyMjEzNDM5WhgPMjEyNjExMDgyMTM0MzlaMBwxGjAYBgNVBAMMEWtvbWFuZG8tdGVzdC1mdHBzMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE5yv/14U3lEllZDHgw6I25TvvyGMVjfcZw9TY+cqR6/JtjIbf3Mfp9gUqAtFlByLN8f0JQYaAxcRQRbF8+DGyH6NkMGIwHQYDVR0OBBYEFMHuffwqjmnt7QQ8V6TFEJtmGSgSMB8GA1UdIwQYMBaAFMHuffwqjmnt7QQ8V6TFEJtmGSgSMA8GA1UdEwEB/wQFMAMBAf8wDwYDVR0RBAgwBocEfwAAATAKBggqhkjOPQQDAgNIADBFAiB7hzdPquL8R0rHfSpAHZgjUx/XzSS8mtNG2CBJQkfflgIhAPbGv51mTS6Jw/Naa0SM0lRU84TwFV6+8ML0labL62Q2";
const KEY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgcOYlg2lwJwudDGSdO72SiV0Iuu1K2j+oyX6xy9X1abOhRANCAATnK//XhTeUSWVkMeDDojblO+/IYxWN9xnD1Nj5ypHr8m2Mht/cx+n2BSoC0WUHIs3x/QlBhoDFxFBFsXz4MbIf";

fn certificate() -> CertificateDer<'static> {
    CertificateDer::from(base64::engine::general_purpose::STANDARD.decode(CERT).unwrap())
}

fn tls_config() -> ServerConfig {
    let key = PrivatePkcs8KeyDer::from(base64::engine::general_purpose::STANDARD.decode(KEY).unwrap());
    ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate()], key.into())
        .unwrap()
}

struct Fixture {
    payload: Vec<u8>,
    reported_size: Option<u64>,
    /// SIZE answers 213 with no number in it.
    garbled_size: bool,
    epsv: bool,
    tls: bool,
    strict_resumption: bool,
    final_reply: Option<&'static str>,
    final_delay: Duration,
    close_after_data: bool,
    one_way: Duration,
    bytes_per_sec: Option<u64>,
    commands: Mutex<Vec<String>>,
}

impl Fixture {
    fn new(payload: Vec<u8>) -> Self {
        Self {
            reported_size: Some(payload.len() as u64),
            payload,
            garbled_size: false,
            epsv: true,
            tls: false,
            strict_resumption: false,
            final_reply: Some("226 Complete"),
            final_delay: Duration::ZERO,
            close_after_data: false,
            one_way: Duration::ZERO,
            bytes_per_sec: None,
            commands: Mutex::default(),
        }
    }

    fn proxied_port(&self, port: u16) -> u16 {
        if self.one_way.is_zero() {
            port
        } else {
            delay_proxy::DelayProxy::start(port, self.one_way, self.bytes_per_sec).port
        }
    }

    async fn start(self: &Arc<Self>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = self.proxied_port(listener.local_addr().unwrap().port());
        let tls = self.tls.then(|| Tls::new(Some(tls::fingerprint(&certificate()))).unwrap());
        let fixture = self.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let fixture = fixture.clone();
                tokio::spawn(async move {
                    if let Err(err) = fixture.session(tcp).await {
                        assert!(
                            matches!(
                                err.kind(),
                                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
                            ),
                            "{err}"
                        );
                    }
                });
            }
        });
        Server {
            address: "127.0.0.1".into(),
            port,
            tls,
        }
    }

    async fn session(&self, tcp: TcpStream) -> io::Result<()> {
        let mut control = BufStream::new(tcp);
        reply(&mut control, "220 Ready").await?;
        if self.tls {
            assert_eq!(command(&mut control).await?, "AUTH TLS");
            reply(&mut control, "234 Start TLS").await?;
            // A control connection can only resume itself. Its tickets aren't valid on
            // another control connection's data socket.
            let config = tls_config();
            let socket = TlsAcceptor::from(Arc::new(config.clone())).accept(control.into_inner()).await?;
            let mut data_config = config;
            data_config.send_tls13_tickets = 0;
            self.commands(BufStream::new(socket), Some(TlsAcceptor::from(Arc::new(data_config))))
                .await
        } else {
            self.commands(control, None).await
        }
    }

    async fn commands<S: AsyncRead + AsyncWrite + Unpin>(&self, mut control: BufStream<S>, tls: Option<TlsAcceptor>) -> io::Result<()> {
        let mut data = None;
        let mut binary = false;
        loop {
            let cmd = command(&mut control).await?;
            if cmd.is_empty() {
                return Ok(());
            }
            self.commands.lock().unwrap().push(cmd.clone());
            let response = match cmd.as_str() {
                "PBSZ 0" | "PROT P" | "NOOP" => "200 OK".into(),
                "USER alice" => "230 Signed in".into(),
                "TYPE I" => {
                    binary = true;
                    "200 Binary".into()
                }
                "PWD" => "257 \"/\"".into(),
                "MLST /file" => format!("250-Facts\r\n type=file;size={}; /file\r\n250 End", self.payload.len()),
                "SIZE /file" => {
                    assert!(binary, "SIZE must measure the binary representation");
                    if self.garbled_size {
                        "213 File status".into()
                    } else {
                        self.reported_size
                            .map_or_else(|| "502 No SIZE".into(), |size| format!("213 {size}"))
                    }
                }
                "EPSV" if !self.epsv => "502 No EPSV".into(),
                "EPSV" | "PASV" => {
                    let listener = TcpListener::bind("127.0.0.1:0").await?;
                    let port = self.proxied_port(listener.local_addr()?.port());
                    data = Some(listener);
                    if cmd == "EPSV" {
                        format!("229 Extended Passive Mode (|||{port}|)")
                    } else {
                        // Only the port is usable. The listener is on the control peer.
                        format!("227 Passive Mode (10,0,0,1,{},{})", port >> 8, port & 255)
                    }
                }
                "RETR /file" => {
                    assert!(binary, "setting binary type protects the file's bytes");
                    reply(&mut control, "150 Opening data").await?;
                    let (mut socket, _) = data.take().expect("passive command first").accept().await?;
                    if let Some(tls) = &tls {
                        let mut socket = tls.accept(socket).await?;
                        if self.strict_resumption && socket.get_ref().1.handshake_kind() != Some(HandshakeKind::Resumed) {
                            reply(&mut control, "522 TLS session reuse required").await?;
                            continue;
                        }
                        socket.write_all(&self.payload).await?;
                        socket.shutdown().await?;
                    } else {
                        socket.write_all(&self.payload).await?;
                        socket.shutdown().await?;
                    }
                    if self.close_after_data {
                        return control.shutdown().await;
                    }
                    if !self.final_delay.is_zero() {
                        tokio::time::sleep(self.final_delay).await;
                    }
                    if let Some(final_reply) = self.final_reply {
                        reply(&mut control, final_reply).await?;
                    }
                    continue;
                }
                cmd => panic!("unexpected FTP command {cmd}"),
            };
            reply(&mut control, &response).await?;
        }
    }
}

async fn command<S: AsyncRead + AsyncWrite + Unpin>(control: &mut BufStream<S>) -> io::Result<String> {
    let mut line = String::new();
    control.read_line(&mut line).await?;
    line.truncate(line.trim_end().len());
    Ok(line)
}

async fn reply<S: AsyncRead + AsyncWrite + Unpin>(control: &mut BufStream<S>, text: &str) -> io::Result<()> {
    control.write_all(text.as_bytes()).await?;
    control.write_all(b"\r\n").await?;
    control.flush().await
}

async fn sign_in_to(server: &Server) -> (Stream, Login, Features) {
    let mut stream = connect(server).await.unwrap();
    let login = Login {
        user: "alice".into(),
        password: Zeroizing::new("unused".into()),
    };
    let features = Features {
        mlsd: true,
        ..Features::default()
    };
    sign_in(&mut stream, &login, &features).await.unwrap();
    (stream, login, features)
}

async fn open(fixture: &Arc<Fixture>) -> Ftp {
    let server = fixture.start().await;
    let (stream, login, features) = sign_in_to(&server).await;
    Ftp::new(server, login, features, stream).await
}

struct Destination(PathBuf);

impl Destination {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("komando-ftp-download-{}", crate::model::new_id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Destination {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn epsv_downloads_use_binary_mode() {
    let fixture = Arc::new(Fixture::new(b"\0\xff\r\n\n".to_vec()));
    let ftp = open(&fixture).await;
    let local = Destination::new();
    let saved = ftp.download("/file", &local.0, &Progress::default()).await.unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), fixture.payload);
    let commands = fixture.commands.lock().unwrap();
    assert!(commands.windows(2).any(|pair| pair == ["EPSV", "RETR /file"]));
    assert!(!commands.iter().any(|cmd| cmd == "PASV"));
}

#[tokio::test]
async fn ipv4_download_falls_back_to_pasv_on_the_control_peer() {
    let fixture = Arc::new(Fixture {
        epsv: false,
        ..Fixture::new(b"behind NAT".to_vec())
    });
    let ftp = open(&fixture).await;
    let local = Destination::new();
    for _ in 0..2 {
        let saved = ftp.download("/file", &local.0, &Progress::default()).await.unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), fixture.payload);
    }
    let commands = fixture.commands.lock().unwrap();
    assert!(commands.windows(3).any(|part| part == ["EPSV", "PASV", "RETR /file"]));
    assert_eq!(commands.iter().filter(|cmd| *cmd == "EPSV").count(), 1);
    assert_eq!(commands.iter().filter(|cmd| *cmd == "PASV").count(), 2);
}

#[tokio::test]
async fn a_full_download_survives_a_missing_completion_reply() {
    let fixture = Arc::new(Fixture {
        final_reply: None,
        ..Fixture::new(vec![42; 19])
    });
    let ftp = open(&fixture).await;
    let local = Destination::new();
    let saved = tokio::time::timeout(Duration::from_secs(8), ftp.download("/file", &local.0, &Progress::default()))
        .await
        .expect("a missing reply must not keep the transfer open")
        .unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), fixture.payload);
    assert!(ftp.exists("/file").await.unwrap());
    assert_eq!(
        fixture.commands.lock().unwrap().iter().filter(|cmd| *cmd == "USER alice").count(),
        2
    );
}

#[tokio::test]
async fn a_late_completion_reply_cannot_reach_the_next_command() {
    let fixture = Arc::new(Fixture {
        final_delay: Duration::from_secs(8),
        ..Fixture::new(vec![])
    });
    let ftp = open(&fixture).await;
    let local = Destination::new();
    let saved = tokio::time::timeout(Duration::from_secs(6), ftp.download("/file", &local.0, &Progress::default()))
        .await
        .expect("the empty file matched SIZE 0")
        .unwrap();
    assert_eq!(std::fs::metadata(saved).unwrap().len(), 0);
    assert!(ftp.exists("/file").await.unwrap());
    assert_eq!(
        fixture.commands.lock().unwrap().iter().filter(|cmd| *cmd == "USER alice").count(),
        2
    );
}

#[tokio::test]
async fn an_unreadable_size_reply_does_not_stop_the_download() {
    let fixture = Arc::new(Fixture {
        garbled_size: true,
        ..Fixture::new(b"sized oddly".to_vec())
    });
    let ftp = open(&fixture).await;
    let local = Destination::new();
    let saved = ftp.download("/file", &local.0, &Progress::default()).await.unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), fixture.payload);
}

#[tokio::test]
async fn a_download_with_no_size_confirmation_still_needs_a_positive_reply() {
    for reported_size in [None, Some(50)] {
        let fixture = Arc::new(Fixture {
            reported_size,
            close_after_data: true,
            ..Fixture::new(b"short".to_vec())
        });
        let ftp = open(&fixture).await;
        let local = Destination::new();
        let err = ftp.download("/file", &local.0, &Progress::default()).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Connection);
        assert_eq!(std::fs::read_dir(&local.0).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn matching_the_size_does_not_override_a_negative_completion_reply() {
    let fixture = Arc::new(Fixture {
        final_reply: Some("426 Transfer aborted\r\n226 Aborted transfer closed"),
        ..Fixture::new(b"complete size".to_vec())
    });
    let ftp = open(&fixture).await;
    let local = Destination::new();
    let err = ftp.download("/file", &local.0, &Progress::default()).await.unwrap_err();
    // 426 is a connection error (retried automatically), worded without the path.
    assert_eq!((err.kind, err.message.as_str()), (ErrorKind::Connection, "Transfer aborted"));
    assert_eq!(std::fs::read_dir(&local.0).unwrap().count(), 0);
    assert!(ftp.exists("/file").await.unwrap());
    assert_eq!(
        fixture.commands.lock().unwrap().iter().filter(|cmd| *cmd == "USER alice").count(),
        2
    );
}

#[tokio::test]
async fn ftps_download_resumes_its_own_control_connections_tls_session() {
    let fixture = Arc::new(Fixture {
        tls: true,
        strict_resumption: true,
        ..Fixture::new(b"private".to_vec())
    });
    let ftp = open(&fixture).await;
    // Keep a second control connection signed in. Its newer ticket cannot resume the first.
    let mut first = ftp.conn().await.unwrap();
    let _second = ftp.conn().await.unwrap();
    first.keep = true;
    drop(first);
    let local = Destination::new();
    let saved = ftp.download("/file", &local.0, &Progress::default()).await.unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), fixture.payload);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "FTP throughput benchmark"]
async fn download_throughput() {
    let local = Destination::new();
    for (tls, slow, mib) in [(false, false, 64), (true, false, 64), (false, true, 4), (true, true, 4)] {
        let mut fixture = Fixture::new((0..mib * 1024 * 1024).map(|i| (i % 251) as u8).collect());
        fixture.tls = tls;
        if slow {
            fixture.one_way = Duration::from_millis(50);
            fixture.bytes_per_sec = Some(1024 * 1024);
        }
        let fixture = Arc::new(fixture);
        let ftp = open(&fixture).await;
        let mut times = Vec::new();
        for _ in 0..if slow { 3 } else { 5 } {
            let start = Instant::now();
            let progress = Progress::default();
            let saved = ftp.download("/file", &local.0, &progress).await.unwrap();
            times.push(start.elapsed());
            assert_eq!(progress.done.load(Ordering::Relaxed), fixture.payload.len() as u64);
            assert_eq!(std::fs::read(&saved).unwrap(), fixture.payload);
            std::fs::remove_file(saved).unwrap();
        }
        times.sort_unstable();
        let median = times[times.len() / 2];
        eprintln!(
            "tls={tls} slow={slow} {mib} MiB in {median:.3?} ({:.2} MiB/s), samples {times:.3?}",
            mib as f64 / median.as_secs_f64()
        );
    }
}
