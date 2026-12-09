use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use suppaftp::{FtpError, FtpResult, Mode, Status};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::super::{WRITE_BUF, download_watch, transfer_buf_len};
use super::{CHUNK, COMMAND_TIMEOUT, Conn, ErrorKind, OpError, Progress, ftp_error, revision_fact, timed};

pub(super) type Data = suppaftp::tokio::TransferStream<suppaftp::tokio::AsyncRustlsStream>;

/// How long to wait for the control reply after receiving the exact binary SIZE and data EOF.
const COMPLETION_GRACE: Duration = Duration::from_secs(3);

impl Conn<'_> {
    /// SIZE describes the actual bytes of a binary transfer. Listing sizes can be estimates
    /// or describe a symlink instead of its target. A refused or unreadable answer isn't a
    /// failure: the download goes ahead without a size, as for a server with no SIZE.
    pub(super) async fn download_size(&mut self, remote: &str) -> Result<Option<u64>, OpError> {
        let result = timed(self.size(remote)).await;
        Ok(revision_fact(self, result, remote)?.map(|size| size as u64))
    }

    /// Try EPSV first for file downloads. An IPv4 server that works only with PASV gets
    /// PASV for later downloads too. Both use the control connection's peer address.
    pub(super) async fn start_download(&mut self, remote: &str, offset: usize) -> Result<Data, OpError> {
        let result = self.start_download_raw(remote, offset).await;
        self.settle_download(result, remote)
    }

    /// `start_download` with the server's own answer, for a resume to tell a refused REST
    /// from a lost connection. A nonzero `offset` is sent as REST before each RETR tried.
    pub(super) async fn start_download_raw(&mut self, remote: &str, offset: usize) -> FtpResult<Data> {
        // A data stream cut short may leave a completion reply on the control connection.
        self.keep = false;
        let peer = self.get_ref().await.peer_addr().map_err(FtpError::ConnectionError)?;
        let ipv4 = peer.ip().to_canonical().is_ipv4();
        if ipv4 && self.ftp.pasv_downloads.load(Ordering::Relaxed) {
            return self.retr_from(remote, offset).await;
        }

        self.set_mode(Mode::ExtendedPassive);
        let mut result = self.retr_from(remote, offset).await;
        if ipv4 {
            // Other data commands still use the connection's ordinary passive mode.
            self.set_mode(Mode::Passive);
            if let Err(FtpError::UnexpectedResponse(reply)) = &result
                && matches!(
                    reply.status,
                    Status::BadCommand
                        | Status::BadArguments
                        | Status::NotImplemented
                        | Status::NotImplementedParameter
                        | Status::CommandNotImplemented
                        | Status::ExtendedPassiveMode
                )
            {
                result = self.retr_from(remote, offset).await;
                if result.is_ok() {
                    self.ftp.pasv_downloads.store(true, Ordering::Relaxed);
                }
            }
        }
        result
    }

    async fn retr_from(&mut self, remote: &str, offset: usize) -> FtpResult<Data> {
        if offset > 0 {
            timed(self.resume_transfer(offset)).await?;
        }
        timed(self.retr_as_stream(remote)).await
    }
}

/// Copy a download into `output`, then check the server's completion reply. With `exact`
/// (a resumed transfer), the data must end at exactly `size` bytes in all: a wrong length asks
/// the caller for a full restart even if the overlap matched (for example, on a server that
/// sent the file from its beginning despite accepting REST). Without it, `size` (from SIZE)
/// only lets a file received in full finish when the server never sends its final reply.
#[allow(clippy::too_many_arguments)]
pub(super) async fn receive(
    c: &mut Conn<'_>,
    mut input: Data,
    output: &mut tokio::fs::File,
    remote: &str,
    local: &Path,
    progress: &Progress,
    size: Option<u64>,
    exact: bool,
) -> Result<bool, OpError> {
    c.keep = false;
    let mut buf = vec![0; transfer_buf_len(size, CHUNK)];
    let mut writer = tokio::io::BufWriter::with_capacity(transfer_buf_len(size, WRITE_BUF), output);
    let copy_result: Result<bool, OpError> = loop {
        let n = match read_data(&mut input, &mut buf, remote, progress).await {
            Ok(n) => n,
            Err(err) => break Err(err),
        };
        if n == 0 {
            break Ok(true);
        }
        if exact && size.is_some_and(|size| n as u64 > size.saturating_sub(progress.completed())) {
            break Ok(false);
        }
        if let Err(e) = writer.write_all(&buf[..n]).await {
            break Err(OpError::local(&e, local));
        }
        progress.add(n as u64);
    };
    // Flush buffered bytes before checking the server's reply or returning an error so any
    // checkpoint matches what reached the OS file.
    if !matches!(&copy_result, Err(e) if e.kind == ErrorKind::Canceled) {
        writer.flush().await.map_err(|e| OpError::local(&e, local))?;
    }
    if !copy_result? {
        return Ok(false);
    }

    progress.check()?;
    let verified = size == Some(progress.completed());
    let wait = if verified { COMPLETION_GRACE } else { COMMAND_TIMEOUT };
    let reply = tokio::select! {
        biased;
        () = progress.cancelled() => return Err(OpError::canceled()),
        reply = tokio::time::timeout(wait, input.finish()) => reply,
    };
    // Anything except a positive completion leaves room for another reply (such as
    // 426 followed by 226). A late reply must never reach the next command in the pool.
    c.keep = matches!(reply, Ok(Ok(())));
    progress.check()?;
    match reply {
        Ok(Ok(())) => {}
        Ok(Err(FtpError::ConnectionError(_))) | Err(_) if verified => {
            log::debug!("FTP download {remote} reached its exact SIZE without a completion reply");
        }
        Ok(Err(err)) => return Err(ftp_error(err).at(remote)),
        Err(_) => return Err(OpError::new(ErrorKind::Connection, "The server stopped responding")),
    }
    Ok(!exact || verified)
}

/// The next part of a download. Data may pause for longer than a command takes to answer on a
/// slow link, so the limit is the downloads' stall watchdog rather than `COMMAND_TIMEOUT`.
pub(super) async fn read_data(input: &mut Data, buf: &mut [u8], remote: &str, progress: &Progress) -> Result<usize, OpError> {
    download_watch::read(progress, None, input.read(buf))
        .await?
        .map_err(|e| ftp_error(FtpError::ConnectionError(e)).at(remote))
}
