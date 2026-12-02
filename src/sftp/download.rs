//! A single-file download's local reservation, including the remote revision it came from.
//! Only the owning Transfer can reuse this reservation. Keeping its file handle avoids
//! reopening a path that may now point somewhere else.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::{ErrorKind, OpError, Progress, finish_local, reserve_local, set_local_mode};

/// Retains an interrupted download for retries of the same Transfer, including after a
/// reconnect. Dropping it (for example, when the user dismisses the Transfer) cleans up.
#[derive(Default)]
pub struct DownloadRetry(tokio::sync::Mutex<DownloadState>);

impl DownloadRetry {
    pub(super) async fn lock(&self) -> tokio::sync::MutexGuard<'_, DownloadState> {
        let mut state = self.0.lock().await;
        state.keep = true;
        state
    }
}

/// Both fields must be available before using a partial file from an earlier attempt.
#[derive(PartialEq, Eq)]
pub(super) struct Revision {
    pub size: u64,
    pub modified: (i64, u32),
}

#[derive(Default)]
pub(super) struct DownloadState {
    pub keep: bool,
    partial: Option<Partial>,
}

impl DownloadState {
    pub async fn discard(&mut self) {
        if let Some(mut partial) = self.partial.take() {
            drop(partial.output.take());
            let result = tokio::fs::remove_file(&partial.path).await;
            partial.owned = false;
            report_cleanup(&partial.path, result);
        }
    }

    pub async fn after(&mut self, result: &Result<PathBuf, OpError>, progress: &Progress) {
        if !self.keep
            || progress.check().is_err()
            || result
                .as_ref()
                .is_err_and(|e| matches!(e.kind, ErrorKind::Canceled | ErrorKind::Local))
            || self
                .partial
                .as_ref()
                .is_some_and(|p| p.length == 0 || p.revision.is_none())
        {
            self.discard().await;
        }
    }

    /// Get the previously reserved file if this is still the same remote file and local
    /// destination. The recorded length is a checkpoint, so an aborted future or failed
    /// disk write cannot leave extra unverified bytes eligible for reuse.
    pub fn reusable(
        &mut self,
        dir: &Path,
        protocol: &str,
        remote: &str,
        revision: Option<&Revision>,
    ) -> Option<&mut Partial> {
        self.partial.as_mut().filter(|p| {
            revision.is_some_and(|revision| p.length <= revision.size)
                && p.revision.as_ref() == revision
                && p.target.parent() == Some(dir)
                && p.protocol == protocol
                && p.remote == remote
                && p.length > 0
        })
    }

    pub async fn reserve(
        &mut self,
        dir: &Path,
        name: &str,
        protocol: &'static str,
        remote: &str,
        revision: Option<Revision>,
    ) -> Result<&mut Partial, OpError> {
        self.discard().await;
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| OpError::local(&e, dir))?;
        let (target, path, output) = reserve_local(dir, name, false).await?;
        Ok(self.partial.insert(Partial {
            target,
            path,
            output,
            protocol,
            remote: remote.to_string(),
            revision,
            length: 0,
            owned: true,
        }))
    }

    pub async fn finish(
        &mut self,
        mode: Option<u32>,
        progress: &Progress,
    ) -> Result<PathBuf, OpError> {
        progress.check()?;
        let mut partial = self.partial.take().expect("a download was reserved");
        let mut output = partial.output.take().expect("the partial file is open");
        // A failed last write is only told by flush: sync_all could publish a short file.
        output
            .flush()
            .await
            .map_err(|e| OpError::local(&e, &partial.path))?;
        output
            .sync_all()
            .await
            .map_err(|e| OpError::local(&e, &partial.path))?;
        drop(output);
        progress.check()?;
        set_local_mode(&partial.path, mode).await;
        let result = finish_local(&partial.path, &partial.target).await;
        if result.is_ok() {
            partial.owned = false;
        }
        result
    }
}

pub(super) struct Partial {
    target: PathBuf,
    pub path: PathBuf,
    output: Option<File>,
    protocol: &'static str,
    remote: String,
    revision: Option<Revision>,
    /// Contiguous bytes known to have been written in order.
    pub length: u64,
    owned: bool,
}

impl Partial {
    pub fn writer(&mut self) -> (&mut File, &Path) {
        (
            self.output.as_mut().expect("the partial file is open"),
            &self.path,
        )
    }

    pub async fn position(&mut self, length: u64) -> Result<(), OpError> {
        let (file, path) = self.writer();
        file.set_len(length)
            .await
            .map_err(|e| OpError::local(&e, path))?;
        file.seek(SeekFrom::Start(length))
            .await
            .map_err(|e| OpError::local(&e, path))?;
        self.length = length;
        Ok(())
    }

    /// Verify the join with a small read before appending. For FTP, keep the requested
    /// offset nonzero so an accepted but ignored REST can be detected.
    pub async fn overlap(
        &mut self,
        leave_first_byte: bool,
    ) -> Result<Option<(u64, Vec<u8>)>, OpError> {
        let end = self.length;
        let start = end
            .saturating_sub(8 * 1024)
            .max(u64::from(leave_first_byte));
        if start >= end {
            return Ok(None);
        }
        let (file, path) = self.writer();
        if file
            .metadata()
            .await
            .map_err(|e| OpError::local(&e, path))?
            .len()
            < end
        {
            return Ok(None);
        }
        let mut bytes = vec![0; (end - start) as usize];
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| OpError::local(&e, path))?;
        file.read_exact(&mut bytes)
            .await
            .map_err(|e| OpError::local(&e, path))?;
        Ok(Some((start, bytes)))
    }

    /// Retain the bytes reported written before a server error, after checking the final
    /// buffered write. Bytes from an unconfirmed FTP restart are rolled back by its caller.
    pub async fn checkpoint(&mut self, progress: &Progress) -> Result<(), OpError> {
        let length = progress.completed();
        let (file, path) = self.writer();
        file.flush().await.map_err(|e| OpError::local(&e, path))?;
        self.length = length;
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        drop(self.output.take());
        if self.owned {
            let path = self.path.clone();
            crate::session::ssh::runtime().spawn_blocking(move || {
                let result = std::fs::remove_file(&path);
                report_cleanup(&path, result);
            });
        }
    }
}

fn report_cleanup(path: &Path, result: std::io::Result<()>) {
    if let Err(e) = crate::model::ignore_not_found(result) {
        log::warn!(
            "Could not remove the partial download at {}: {e}",
            path.display()
        );
    }
}
