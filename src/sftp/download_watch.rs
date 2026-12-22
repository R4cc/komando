use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Instant;

use super::{ErrorKind, OpError, Progress};

/// Time allowed without incoming data. A large SFTP reply can take far longer than a round
/// trip, and FTP data can stop even while the control connection keeps answering.
const STALL: Duration = Duration::from_secs(60);

/// Incoming bytes on an SFTP channel, including incomplete SFTP packets. The SFTP library
/// only wakes a request once its entire reply arrives.
pub(super) struct ReceiveActivity {
    opened: Instant,
    last_ms: AtomicU64,
    closed: AtomicBool,
    /// Folder entries the server has sent, and the bytes they took.
    listed: AtomicU64,
    listed_bytes: AtomicU64,
}

impl ReceiveActivity {
    fn last(&self) -> Instant {
        self.opened + Duration::from_millis(self.last_ms.load(Ordering::Relaxed))
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub(super) fn mark_stalled(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// Even when unrelated traffic keeps the shared SFTP channel busy, a single read reply cannot
/// stay unanswered forever.
const MAX_READ_WAIT: Duration = Duration::from_secs(600);

pub(super) struct Idle {
    started: Instant,
    since: Instant,
}

impl Idle {
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self { started: now, since: now }
    }

    pub(super) async fn wait(&mut self, activity: Option<&ReceiveActivity>) -> OpError {
        loop {
            let cap = self.started + MAX_READ_WAIT;
            let next = (self.since + STALL).min(cap);
            tokio::time::sleep_until(next).await;
            if next >= cap {
                if let Some(activity) = activity {
                    activity.mark_stalled();
                }
                return OpError::new(
                    ErrorKind::Connection,
                    format!("Download stalled after {} seconds without a reply", MAX_READ_WAIT.as_secs()),
                );
            }
            match activity.map(ReceiveActivity::last) {
                Some(last) if last > self.since => self.since = last,
                _ => {
                    if let Some(activity) = activity {
                        activity.mark_stalled();
                    }
                    return OpError::new(
                        ErrorKind::Connection,
                        format!("Download stalled after {} seconds without data", STALL.as_secs()),
                    );
                }
            }
        }
    }
}

/// Wait for the next chunk or reply. The time spent writing a chunk to disk is outside the
/// watchdog, as is time spent waiting for a turn to issue the first read.
pub(super) async fn read<T>(
    progress: &Progress,
    activity: Option<&ReceiveActivity>,
    future: impl Future<Output = T>,
) -> Result<T, OpError> {
    let mut idle = Idle::new();
    tokio::select! {
        biased;
        () = progress.cancelled() => Err(OpError::canceled()),
        result = future => Ok(result),
        stalled = idle.wait(activity) => Err(stalled),
    }
}

pub(super) struct Watched<S> {
    inner: S,
    activity: Arc<ReceiveActivity>,
    packets: Packets,
}

/// Follows the SFTP packets in the incoming bytes, to count the folder entries in them. The SFTP
/// library collects a whole folder before it returns any of it.
#[derive(Default)]
struct Packets {
    /// The current packet's length, type, request and, in a listing's reply, how many entries.
    header: [u8; 13],
    have: usize,
    /// What is left of the packet after its header.
    rest: usize,
}

impl Packets {
    const NAME: u8 = 104;

    fn follow(&mut self, mut bytes: &[u8], activity: &ReceiveActivity) {
        while !bytes.is_empty() {
            if self.rest > 0 {
                let skip = self.rest.min(bytes.len());
                self.rest -= skip;
                bytes = &bytes[skip..];
                continue;
            }
            // Only a listing's reply is read past its type.
            let want = if self.have >= 5 && self.header[4] == Self::NAME { 13 } else { 5 };
            let take = (want - self.have).min(bytes.len());
            self.header[self.have..self.have + take].copy_from_slice(&bytes[..take]);
            self.have += take;
            bytes = &bytes[take..];
            if self.have < want {
                return;
            }
            let number = |at: usize| u32::from_be_bytes(self.header[at..at + 4].try_into().unwrap());
            let len = number(0) as usize + 4;
            if want == 5 && self.header[4] == Self::NAME && len >= 13 {
                continue;
            }
            if want == 13 {
                activity.listed.fetch_add(number(9).into(), Ordering::Relaxed);
                activity.listed_bytes.fetch_add(len as u64, Ordering::Relaxed);
            }
            self.rest = len.saturating_sub(want);
            self.have = 0;
        }
    }
}

/// The most of one folder that is listed. A folder this large is of no use in a list, and a
/// server that never stops sending entries must not fill the memory.
const LISTED: u64 = 1_000_000;
const LISTED_BYTES: u64 = 256 * 1024 * 1024;

/// Wait for a folder's listing, up to those limits. Other listings on the channel at the same
/// time count towards them too.
pub(super) async fn list<T>(activity: &ReceiveActivity, listing: impl Future<Output = Result<T, OpError>>) -> Result<T, OpError> {
    let counts = || (activity.listed.load(Ordering::Relaxed), activity.listed_bytes.load(Ordering::Relaxed));
    let (listed, bytes) = counts();
    let too_large = async {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let now = counts();
            if now.0 - listed > LISTED || now.1 - bytes > LISTED_BYTES {
                return;
            }
        }
    };
    tokio::select! {
        biased;
        result = listing => result,
        () = too_large => Err(OpError::new(ErrorKind::Other, TOO_MANY_ITEMS)),
    }
}

/// A folder over the limits on listings, here and on FTP servers.
pub(super) const TOO_MANY_ITEMS: &str = "This folder has too many items to list";

impl<S> Watched<S> {
    pub(super) fn new(inner: S) -> (Self, Arc<ReceiveActivity>) {
        let activity = Arc::new(ReceiveActivity {
            opened: Instant::now(),
            last_ms: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            listed: AtomicU64::new(0),
            listed_bytes: AtomicU64::new(0),
        });
        (Self { inner, activity: activity.clone(), packets: Packets::default() }, activity)
    }
}

impl<S> Drop for Watched<S> {
    fn drop(&mut self) {
        self.activity.closed.store(true, Ordering::Relaxed);
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.inner).poll_read(cx, buf);
        if buf.filled().len() > before {
            let this = &mut *self;
            this.activity.last_ms.store(this.activity.opened.elapsed().as_millis() as u64, Ordering::Relaxed);
            this.packets.follow(&buf.filled()[before..], &this.activity);
        } else if result.is_ready() && buf.remaining() > 0 {
            self.activity.closed.store(true, Ordering::Relaxed);
        }
        result
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test(start_paused = true)]
    async fn a_slow_sftp_reply_keeps_its_deadline_while_bytes_arrive() {
        for watchdog in [false, true] {
            let (mut output, input) = tokio::io::duplex(16);
            let (mut input, activity) = Watched::new(input);
            let started = Instant::now();
            let sending = tokio::spawn(async move {
                for byte in b"abc" {
                    tokio::time::sleep(Duration::from_secs(50)).await;
                    output.write_u8(*byte).await.unwrap();
                }
            });
            let mut reply = [0; 3];
            let reading = input.read_exact(&mut reply);
            if watchdog {
                read(&Progress::default(), Some(&activity), reading).await.unwrap().unwrap();
                assert_eq!(&reply, b"abc");
                assert!((Duration::from_secs(150)..Duration::from_secs(151)).contains(&started.elapsed()));
                eprintln!("receive-idle watchdog let the SFTP reply finish in {:?}", started.elapsed());
            } else {
                let old_timeout = Duration::from_secs(super::super::REQUEST_TIMEOUT_SECS);
                assert!(tokio::time::timeout(old_timeout, reading).await.is_err());
                assert!((old_timeout..old_timeout + Duration::from_secs(1)).contains(&started.elapsed()));
                eprintln!("fixed SFTP reply deadline expired after {:?}", started.elapsed());
            }
            sending.abort();
            let _ = sending.await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_wakes_every_download_read_immediately() {
        let progress = Progress::default();
        let started = Instant::now();
        let (first, second, ()) = tokio::join!(
            read(&progress, None, std::future::pending::<()>()),
            read(&progress, None, std::future::pending::<()>()),
            async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                progress.cancel();
            },
        );
        assert_eq!(first.unwrap_err().kind, ErrorKind::Canceled);
        assert_eq!(second.unwrap_err().kind, ErrorKind::Canceled);
        assert!((Duration::from_secs(1)..Duration::from_millis(1010)).contains(&started.elapsed()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_download_marks_its_channel_unhealthy_for_retry() {
        let (_output, input) = tokio::io::duplex(16);
        let (_input, activity) = Watched::new(input);
        assert!(!activity.is_closed());
        let err = read(&Progress::default(), Some(&activity), std::future::pending::<()>()).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Connection);
        assert!(activity.is_closed(), "watchdog timeout must mark the channel unhealthy so retry opens a fresh one");
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 1).to_be_bytes()[..], &[kind], body].concat()
    }

    #[test]
    fn only_entries_in_listing_replies_are_counted_however_the_bytes_arrive() {
        let name = |count: u32| packet(Packets::NAME, &[&7u32.to_be_bytes()[..], &count.to_be_bytes(), &[1; 20]].concat());
        // File data that looks like a listing, an empty packet and a listing cut short.
        let wire = [name(3), packet(103, &name(500)), packet(101, &[]), packet(Packets::NAME, &[0; 3]), name(2)].concat();
        for size in [1, 2, 5, 13, 14, wire.len()] {
            let (_, activity) = Watched::new(tokio::io::empty());
            let mut packets = Packets::default();
            wire.chunks(size).for_each(|chunk| packets.follow(chunk, &activity));
            assert_eq!(activity.listed.load(Ordering::Relaxed), 5, "in pieces of {size}");
            assert_eq!(activity.listed_bytes.load(Ordering::Relaxed), 2 * name(1).len() as u64);
        }
    }

    /// The SFTP library asks for more until the server says there is no more, which one may never do.
    #[tokio::test]
    async fn a_folder_without_an_end_stops_at_the_limit() {
        let (_, activity) = Watched::new(tokio::io::empty());
        activity.listed.store(LISTED * 5, Ordering::Relaxed);
        assert_eq!(list(&activity, async { Ok(1) }).await.unwrap(), 1, "earlier listings don't count");
        let endless = async {
            loop {
                activity.listed.fetch_add(LISTED / 4, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let stopped = tokio::time::timeout(Duration::from_secs(10), list::<()>(&activity, endless)).await.unwrap();
        assert_eq!(stopped.unwrap_err().message, TOO_MANY_ITEMS);
    }
}
