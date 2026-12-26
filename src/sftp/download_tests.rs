//! Exercise the download against SFTP packets so later replies can pass a delayed one.

use super::*;
use russh_sftp::protocol::{Data, Handle, Packet, Read, Status, Version};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, BufReader};

const FILE_LEN: u64 = 32 * 1024 * 1024;
const MAX_AHEAD: u64 = 16 * 1024 * 1024 + 255 * 1024;
pub(super) const SSH_FXP_VERSION: u8 = 2;
pub(super) const SSH_FXP_STATUS: u8 = 101;
pub(super) const SSH_FXP_HANDLE: u8 = 102;
const SSH_FXP_DATA: u8 = 103;

fn file_byte(offset: u64) -> u8 {
    (offset as u32).wrapping_mul(0x9e3779b9).rotate_left(13) as u8
}

pub(super) async fn request(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> Packet {
    let len = stream.read_u32().await.unwrap();
    let mut payload = vec![0; len as usize];
    stream.read_exact(&mut payload).await.unwrap();
    Packet::try_from(&mut payload.into()).unwrap()
}

pub(super) async fn reply(stream: &mut (impl tokio::io::AsyncWrite + Unpin), kind: u8, value: &impl Serialize) {
    let payload = russh_sftp::ser::to_bytes(value).unwrap();
    stream.write_u32(payload.len() as u32 + 1).await.unwrap();
    stream.write_u8(kind).await.unwrap();
    stream.write_all(&payload).await.unwrap();
}

async fn reply_to_read(stream: &mut (impl tokio::io::AsyncWrite + Unpin), read: Read) {
    if read.offset >= FILE_LEN {
        let status = Status { id: read.id, status_code: StatusCode::Eof, error_message: String::new(), language_tag: String::new() };
        reply(stream, SSH_FXP_STATUS, &status).await;
    } else {
        let end = (read.offset + read.len as u64).min(FILE_LEN);
        let data = (read.offset..end).map(file_byte).collect();
        reply(stream, SSH_FXP_DATA, &Data { id: read.id, data }).await;
    }
}

#[tokio::test]
async fn paced_download_bounds_read_ahead_while_the_first_reply_is_delayed() {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        assert!(matches!(request(&mut server).await, Packet::Init(_)));
        reply(&mut server, SSH_FXP_VERSION, &Version::new()).await;
        let Packet::Open(open) = request(&mut server).await else { panic!("expected an open request") };
        let handle = Handle { id: open.id, handle: "file".into() };
        reply(&mut server, SSH_FXP_HANDLE, &handle).await;

        // Let the client exhaust its read-ahead before answering the first request. Waiting
        // on fill_buf keeps the packet unread if the timer wins.
        let mut first = None;
        let mut ahead = 0;
        while tokio::time::timeout(Duration::from_millis(200), server.fill_buf()).await.is_ok() {
            let Packet::Read(read) = request(&mut server).await else { panic!("expected a read request") };
            ahead = ahead.max(read.offset + read.len as u64);
            if read.offset == 0 {
                first = Some(read);
            } else {
                reply_to_read(&mut server, read).await;
            }
        }
        // A short first reply also forces the reader to fill the gap before writing ahead.
        let mut first = first.expect("the first read was held back");
        first.len /= 2;
        reply_to_read(&mut server, first).await;

        loop {
            match request(&mut server).await {
                Packet::Read(read) => reply_to_read(&mut server, read).await,
                Packet::Close(close) => {
                    let status = Status { id: close.id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() };
                    reply(&mut server, SSH_FXP_STATUS, &status).await;
                    return ahead;
                }
                packet => panic!("unexpected request: {packet:?}"),
            }
        }
    });

    let (client, receive_activity) = super::download_watch::Watched::new(client);
    let raw = Arc::new(RawSftpSession::new(client));
    raw.init().await.unwrap();
    let channel = PacedChannel {
        raw,
        receive_activity,
        down: Arc::default(),
        up: Arc::default(),
        max_read: flow::MAX_REQUEST,
        max_write: flow::MAX_REQUEST,
    };
    let handle = channel.open_file("/file", OpenFlags::READ).await.unwrap();
    let file = PacedFile { channel: &channel, handle, size: Some(FILE_LEN) };
    let path = std::env::temp_dir().join(format!("komando-sftp-{}", crate::model::new_id()));
    let mut output = tokio::fs::File::create(&path).await.unwrap();
    let progress = Progress::default();
    tokio::time::timeout(Duration::from_secs(10), file.copy_to(0, &mut output, "/file", &path, &progress))
        .await
        .unwrap()
        .unwrap();
    output.flush().await.unwrap();
    drop(output);
    file.handle.close(None).await.unwrap();
    let ahead = server.await.unwrap();

    let written = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(progress.done.load(Ordering::Relaxed), FILE_LEN);
    assert_eq!(written.len() as u64, FILE_LEN);
    assert!(written.iter().copied().eq((0..FILE_LEN).map(file_byte)));
    eprintln!("Requested {ahead} bytes while the first reply was held");
    assert!(ahead >= 1024 * 1024, "the later requests kept the connection busy");
    assert!(ahead <= MAX_AHEAD, "requested {ahead} bytes before writing the first reply");
}

/// A resume's overlap check runs on the paced channel, which has no request deadline: an
/// unanswered read must still end at the stall limit, or at once when canceled.
#[tokio::test(start_paused = true)]
async fn an_unanswered_paced_overlap_check_stalls_or_cancels() {
    for cancel in [false, true] {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            assert!(matches!(request(&mut server).await, Packet::Init(_)));
            reply(&mut server, SSH_FXP_VERSION, &Version::new()).await;
            let Packet::Open(open) = request(&mut server).await else { panic!("expected an open request") };
            reply(&mut server, SSH_FXP_HANDLE, &Handle { id: open.id, handle: "file".into() }).await;
            // Take the overlap read and every later request, but never answer them.
            loop {
                request(&mut server).await;
            }
        });

        let (client, receive_activity) = super::download_watch::Watched::new(client);
        let raw = Arc::new(RawSftpSession::new_with_config(
            client,
            russh_sftp::client::Config { request_timeout_secs: u32::MAX.into(), ..Default::default() },
        ));
        raw.init().await.unwrap();
        let channel = PacedChannel {
            raw,
            receive_activity,
            down: Arc::default(),
            up: Arc::default(),
            max_read: flow::MAX_REQUEST,
            max_write: flow::MAX_REQUEST,
        };
        let handle = channel.open_file("/file", OpenFlags::READ).await.unwrap();
        let mut input = Download::Paced(PacedFile { channel: &channel, handle, size: Some(FILE_LEN) });
        let progress = Progress::default();
        let started = tokio::time::Instant::now();
        let checking = tokio::time::timeout(Duration::from_secs(120), input.matches_overlap(1024, &[0; 64], "/file", &progress));
        let (result, ()) = tokio::join!(checking, async {
            if cancel {
                tokio::time::sleep(Duration::from_secs(1)).await;
                progress.cancel();
            }
        });
        let err = result.expect("the overlap check never ended").unwrap_err();
        if cancel {
            assert_eq!(err.kind, ErrorKind::Canceled);
            assert!(started.elapsed() < Duration::from_secs(2));
        } else {
            assert_eq!(err.kind, ErrorKind::Connection, "{err}");
            assert!(started.elapsed() >= Duration::from_secs(60));
        }
        drop(input);
        server.abort();
    }
}
