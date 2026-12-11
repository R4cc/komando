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
}

impl<S> Watched<S> {
    pub(super) fn new(inner: S) -> (Self, Arc<ReceiveActivity>) {
        let activity = Arc::new(ReceiveActivity {
            opened: Instant::now(),
            last_ms: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        (Self { inner, activity: activity.clone() }, activity)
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
            self.activity.last_ms.store(self.activity.opened.elapsed().as_millis() as u64, Ordering::Relaxed);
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
