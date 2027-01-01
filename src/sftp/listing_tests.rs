//! Exercise listing a folder against SFTP packets: its batches are asked for ahead, so what the
//! server says after the end, or instead of a batch, must not change what is listed.

use super::download_tests::{SSH_FXP_HANDLE, SSH_FXP_STATUS, SSH_FXP_VERSION, reply, request};
use super::*;
use russh_sftp::protocol::{File, Handle, Name, Packet, Status, Version};
use tokio::io::{AsyncBufReadExt, BufReader};

const SSH_FXP_NAME: u8 = 104;

/// Lists a folder of `batches` items, from a server that answers with `end` after the last batch,
/// and with `after` from then on. Returns the names listed and the most requests that waited for an
/// answer together.
async fn list(batches: &[usize], end: StatusCode, after: StatusCode) -> (Result<Vec<String>, SftpError>, usize) {
    let (client, server) = tokio::io::duplex(1024 * 1024);
    let batches = batches.to_vec();
    let server = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        assert!(matches!(request(&mut server).await, Packet::Init(_)));
        reply(&mut server, SSH_FXP_VERSION, &Version::new()).await;
        let Packet::OpenDir(open) = request(&mut server).await else { panic!("expected an opendir request") };
        reply(&mut server, SSH_FXP_HANDLE, &Handle { id: open.id, handle: "folder".into() }).await;
        let status = |id, status_code| Status { id, status_code, error_message: String::new(), language_tag: String::new() };
        let (mut asked, mut answered, mut at_once, mut listed) = (VecDeque::new(), 0, 0, 0);
        loop {
            // All that is asked before an answer comes, which the client then takes in turn.
            while tokio::time::timeout(Duration::from_millis(20), server.fill_buf()).await.is_ok() {
                match request(&mut server).await {
                    Packet::ReadDir(read) => asked.push_back(read.id),
                    Packet::Close(close) => {
                        assert_eq!(close.handle, "folder".into());
                        assert!(asked.is_empty() || end != StatusCode::Eof, "closed with a batch still on its way");
                        reply(&mut server, SSH_FXP_STATUS, &status(close.id, StatusCode::Ok)).await;
                        return at_once;
                    }
                    packet => panic!("unexpected request: {packet:?}"),
                }
            }
            at_once = at_once.max(asked.len());
            let Some(id) = asked.pop_front() else { continue };
            match batches.get(answered) {
                Some(&count) => {
                    let files = (listed..listed + count).map(|i| File::dummy(format!("file{i}"))).collect();
                    listed += count;
                    reply(&mut server, SSH_FXP_NAME, &Name { id, files }).await;
                }
                None if answered == batches.len() => reply(&mut server, SSH_FXP_STATUS, &status(id, end)).await,
                None => reply(&mut server, SSH_FXP_STATUS, &status(id, after)).await,
            }
            answered += 1;
        }
    });
    let channel = PacedChannel::start(client, REQUEST_TIMEOUT_SECS, None, false).await.unwrap().0;
    let listed = channel.read_dir("/folder").await;
    let at_once = tokio::time::timeout(Duration::from_secs(10), server).await.expect("closed the folder").unwrap();
    (listed.map(|entries| entries.into_iter().map(|(name, _)| name).collect()), at_once)
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("file{i}")).collect()
}

#[tokio::test]
async fn batches_asked_for_ahead_are_listed_in_order() {
    for batches in [vec![], vec![3], vec![0, 2], vec![100, 1], vec![7; 40]] {
        // Some servers call a read past the end an error rather than the end again.
        for after in [StatusCode::Eof, StatusCode::Failure] {
            let (listed, at_once) = list(&batches, StatusCode::Eof, after).await;
            assert_eq!(listed.unwrap(), names(batches.iter().sum()));
            let most = if batches.len() < 40 { 2..=8 } else { MAX_LISTINGS_AT_ONCE..=MAX_LISTINGS_AT_ONCE };
            assert!(most.contains(&at_once), "{at_once} at once for {} batches", batches.len());
        }
    }
}

#[tokio::test]
async fn a_batch_that_fails_fails_the_listing() {
    for batches in [vec![], vec![3], vec![7; 10]] {
        let (listed, _) = list(&batches, StatusCode::PermissionDenied, StatusCode::Eof).await;
        assert!(matches!(listed, Err(SftpError::Status(status)) if status.status_code == StatusCode::PermissionDenied));
    }
}
