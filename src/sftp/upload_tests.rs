//! Exercise small uploads against SFTP packets, so the server can hold its answers back or refuse.

use super::download_tests::{SSH_FXP_HANDLE, SSH_FXP_STATUS, SSH_FXP_VERSION, reply, request};
use super::*;
use russh_sftp::protocol::{Handle, Packet, Status, Version};

/// What the server answers to the write, the permission bits and the close.
#[derive(Clone, Copy)]
struct Answers {
    write: StatusCode,
    mode: StatusCode,
    close: StatusCode,
}

const OK: Answers = Answers { write: StatusCode::Ok, mode: StatusCode::Ok, close: StatusCode::Ok };

/// Uploads a file of `len` bytes that was `size` bytes when looked at, to a server that answers
/// nothing until the file is closed. Returns the outcome and the order the requests came in,
/// with the bytes written.
async fn upload(len: usize, size: u64, mode: Option<u32>, answers: Answers) -> (Result<bool, OpError>, Vec<&'static str>, Vec<u8>) {
    let (client, mut server) = tokio::io::duplex(1024 * 1024);
    let server = tokio::spawn(async move {
        assert!(matches!(request(&mut server).await, Packet::Init(_)));
        reply(&mut server, SSH_FXP_VERSION, &Version::new()).await;
        let Packet::Open(open) = request(&mut server).await else { panic!("expected an open request") };
        reply(&mut server, SSH_FXP_HANDLE, &Handle { id: open.id, handle: "file".into() }).await;
        let (mut seen, mut written, mut held) = (vec![], vec![], vec![]);
        loop {
            let (id, what, code) = match request(&mut server).await {
                Packet::Write(write) => {
                    assert_eq!((write.handle, write.offset), ("file".into(), written.len() as u64));
                    written.extend_from_slice(&write.data);
                    (write.id, "write", answers.write)
                }
                Packet::FSetStat(set) => {
                    assert_eq!(set.attrs.permissions, mode);
                    assert_eq!((set.attrs.size, set.attrs.mtime), (None, None), "only the permission bits");
                    (set.id, "mode", answers.mode)
                }
                Packet::Close(close) => {
                    assert_eq!(close.handle, "file".into());
                    (close.id, "close", answers.close)
                }
                packet => panic!("unexpected request: {packet:?}"),
            };
            seen.push(what);
            held.push((id, code));
            if what == "close" {
                break;
            }
        }
        for (id, status_code) in held {
            let status = Status { id, status_code, error_message: String::new(), language_tag: String::new() };
            reply(&mut server, SSH_FXP_STATUS, &status).await;
        }
        // A handle is closed once: a second close could hit another file's.
        let more = tokio::time::timeout(Duration::from_millis(100), server.read_u8()).await;
        assert!(!matches!(more, Ok(Ok(_))), "a request after the close");
        (seen, written)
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
    let handle = channel.open_file("/file", OpenFlags::WRITE).await.unwrap();
    let path = std::env::temp_dir().join(format!("komando-sftp-up-{}", crate::model::new_id()));
    let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
    std::fs::write(&path, &data).unwrap();
    let mut input = tokio::fs::File::open(&path).await.unwrap();
    let progress = Progress::default();
    let output = Upload::Paced(PacedUpload { channel: &channel, handle });
    let outcome = tokio::time::timeout(Duration::from_secs(10), output.copy_from(&mut input, size, mode, &path, "/file", &progress))
        .await
        .expect("a server holding its answers back until the close is not waited for before");
    std::fs::remove_file(&path).unwrap();
    let (seen, written) = server.await.unwrap();
    if outcome.is_ok() {
        assert_eq!(written, data);
        assert_eq!(progress.done.load(Ordering::Relaxed), len as u64);
    }
    (outcome, seen, written)
}

/// The write, the permission bits and the close all go out before the first answer, in that
/// order: a close first would refuse the rest.
#[tokio::test]
async fn a_small_file_is_written_and_closed_in_one_round_trip() {
    let (outcome, seen, _) = upload(5000, 5000, Some(0o755), OK).await;
    assert!(outcome.unwrap(), "it has the mode");
    assert_eq!(seen, ["write", "mode", "close"]);
    let (outcome, seen, _) = upload(5000, 5000, None, OK).await;
    assert!(!outcome.unwrap());
    assert_eq!(seen, ["write", "close"]);
    let (outcome, seen, _) = upload(0, 0, Some(0o600), OK).await;
    assert!(outcome.unwrap());
    assert_eq!(seen, ["mode", "close"], "an empty file has nothing to write");
}

/// Sending the close early must not hide what became of the write.
#[tokio::test]
async fn a_small_file_the_server_could_not_write_is_an_error() {
    let refused = Answers { write: StatusCode::Failure, ..OK };
    assert!(upload(5000, 5000, Some(0o755), refused).await.0.is_err(), "a full disk");
    let refused = Answers { close: StatusCode::Failure, ..OK };
    assert!(upload(5000, 5000, None, refused).await.0.is_err(), "a server that saves on close");
    // The permission bits are a courtesy: the caller tries again by path.
    let refused = Answers { mode: StatusCode::OpUnsupported, ..OK };
    assert!(!upload(5000, 5000, Some(0o755), refused).await.0.unwrap());
}

/// A file that changed size since it was looked at is still sent as it is now.
#[tokio::test]
async fn a_small_file_that_shrank_is_sent_as_it_is() {
    let (outcome, seen, _) = upload(10, 5000, None, OK).await;
    outcome.unwrap();
    assert_eq!(seen, ["write", "close"]);
}
