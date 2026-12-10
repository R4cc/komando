//! One Komando per data folder on Linux and macOS, as on Windows (see `instance.rs`). A lock
//! on a file in the data folder is the startup gate: two copies writing the same settings,
//! Library and tabs would each save over what the other saved. A later launch asks the running
//! Komando to bring its window forward through a socket in the same private folder, then exits.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK_FILE: &str = "komando.lock";
const SOCKET_FILE: &str = "komando.sock";
/// The whole request: it carries no commands, paths or credentials.
const SHOW: &[u8] = b"show\n";

fn socket_path(dir: &Path) -> PathBuf {
    dir.join(SOCKET_FILE)
}

/// Retain this for the application's lifetime. The lock is released when the process ends,
/// even if it crashes.
pub struct Instance {
    _lock: File,
}

impl Instance {
    /// `None` means an existing Komando was asked to show its window and this launch should exit.
    pub fn claim(dir: &Path) -> anyhow::Result<Option<Self>> {
        crate::model::create_private_dir(dir)?;
        let lock = crate::model::private_file_options().read(true).write(true).create(true).truncate(false).open(dir.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => return Ok(Some(Self { _lock: lock })),
            Err(std::fs::TryLockError::WouldBlock) => {}
            // A file system without locks (some network shares): run unguarded, as before.
            Err(std::fs::TryLockError::Error(err)) => {
                eprintln!("Komando: couldn't lock {}: {err}", dir.join(LOCK_FILE).display());
                return Ok(Some(Self { _lock: lock }));
            }
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(mut stream) = UnixStream::connect(socket_path(dir)) {
                stream.write_all(SHOW)?;
                return Ok(None);
            }
            // The running one may have quit since: then this launch is the one.
            if lock.try_lock().is_ok() {
                return Ok(Some(Self { _lock: lock }));
            }
            // Another launch can win the gate before its window has finished opening.
            if Instant::now() >= deadline {
                anyhow::bail!("The running Komando window did not become ready. Try launching it again.");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Listens for later launches while the window is open. Removes its socket when dropped.
pub struct WindowBinding {
    path: PathBuf,
}

impl WindowBinding {
    /// Call while holding the [`Instance`]: a socket left by a Komando that crashed is replaced.
    /// The receiver gets one message per later launch, to bring the window forward.
    pub fn listen(dir: &Path) -> anyhow::Result<(Self, futures::channel::mpsc::UnboundedReceiver<()>)> {
        let path = socket_path(dir);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        let (sender, receiver) = futures::channel::mpsc::unbounded();
        std::thread::Builder::new().name("instance".into()).spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let mut request = [0u8; SHOW.len()];
                if stream.read_exact(&mut request).is_ok() && request == SHOW && sender.unbounded_send(()).is_err() {
                    break;
                }
            }
        })?;
        Ok((Self { path }, receiver))
    }
}

impl Drop for WindowBinding {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;

    #[test]
    fn a_second_launch_shows_the_running_window_and_exits() {
        let dir = std::env::temp_dir().join(format!("komando-instance-{}", crate::model::new_id()));
        let first = Instance::claim(&dir).unwrap().expect("the first launch runs");
        let (binding, mut shown) = WindowBinding::listen(&dir).unwrap();

        assert!(Instance::claim(&dir).unwrap().is_none(), "a second launch hands over");
        assert_eq!(futures::executor::block_on(shown.next()), Some(()));

        drop(binding);
        drop(first);
        assert!(Instance::claim(&dir).unwrap().is_some(), "once it quit, the next launch runs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_show_request_brings_the_window_forward() {
        let dir = std::env::temp_dir().join(format!("komando-instance-{}", crate::model::new_id()));
        let _first = Instance::claim(&dir).unwrap().unwrap();
        let (_binding, mut shown) = WindowBinding::listen(&dir).unwrap();
        UnixStream::connect(socket_path(&dir)).unwrap().write_all(b"open /etc/passwd\n").unwrap();
        UnixStream::connect(socket_path(&dir)).unwrap().write_all(SHOW).unwrap();
        // The bad request is dropped; the next message is the good one's.
        assert_eq!(futures::executor::block_on(shown.next()), Some(()));
        assert!(shown.try_recv().is_err(), "nothing else was queued");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
