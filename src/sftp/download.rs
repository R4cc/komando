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

    /// Remove a kept partial file before returning. Dropping removes it on a background task,
    /// which a quitting app may never run. A download still running keeps its file.
    pub fn discard_now(&self) {
        if let Ok(mut state) = self.0.try_lock()
            && let Some(mut partial) = state.partial.take()
        {
            drop(partial.output.take());
            partial.owned = false;
            report_cleanup(&partial.path, std::fs::remove_file(&partial.path));
        }
    }
}

/// Both fields must be available before using a partial file from an earlier attempt.
#[derive(PartialEq, Eq)]
pub(super) struct Revision {
    pub size: u64,
    pub modified: (i64, u32),
}

/// What this computer can't hold of files only passing through it on their way to a server: names
/// it doesn't take ("a:b" or "README" beside "readme" on Windows) and permission bits.
#[derive(Default)]
pub(super) struct Origin {
    /// The remote path of each entry that goes by another here, by its path here ("/" separated,
    /// relative to what was downloaded).
    names: std::collections::HashMap<String, String>,
    /// The permission bits of each file whose bits aren't the usual 0644, by its path here.
    modes: std::collections::HashMap<String, u32>,
}

impl Origin {
    pub fn note(&mut self, local: &str, remote: &str, mode: Option<u32>) {
        if local != remote {
            self.names.insert(local.to_string(), remote.to_string());
        }
        // No setuid, setgid or sticky bits, as in uploads (`unusual_mode`).
        if let Some(mode) = mode.map(|mode| mode & 0o777).filter(|mode| *mode != 0o644) {
            self.modes.insert(local.to_string(), mode);
        }
    }

    pub fn name<'a>(&'a self, local: &'a str) -> &'a str {
        self.names.get(local).map_or(local, String::as_str)
    }

    pub fn mode(&self, local: &str) -> Option<u32> {
        self.modes.get(local).copied()
    }
}

#[derive(Default)]
pub(super) struct DownloadState {
    pub keep: bool,
    /// Filled by a download that goes on to another place on a server: see [`Origin`].
    pub origin: Option<Origin>,
    partial: Option<Partial>,
}

impl DownloadState {
    /// For a download that goes on to a server from here.
    pub fn staged() -> Self {
        Self { origin: Some(Origin::default()), ..Self::default() }
    }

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
        // One that only passes through on its way to a server isn't kept here.
        if self.origin.is_none() {
            output
                .sync_all()
                .await
                .map_err(|e| OpError::local(&e, &partial.path))?;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_partial_can_be_removed_without_a_runtime() {
        let dir = std::env::temp_dir().join(format!("komando-discard-now-{}", crate::model::new_id()));
        let retry = DownloadRetry::default();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let path = runtime.block_on(async {
            let mut state = retry.lock().await;
            let revision = Revision { size: 10, modified: (1, 0) };
            let partial = state.reserve(&dir, "file", "sftp", "/file", Some(revision)).await.unwrap();
            partial.writer().0.write_all(b"abc").await.unwrap();
            partial.path.clone()
        });
        drop(runtime);
        assert!(path.exists());
        // As when the app quits: on the UI thread, with nothing left to run a cleanup task.
        retry.discard_now();
        assert!(!path.exists());
        drop(retry);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
