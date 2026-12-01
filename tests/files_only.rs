//! A Files Session's connection: signed in without a shell, it serves SFTP on a server that
//! allows nothing else (`ForceCommand internal-sftp`, a chrooted SFTP account). The test runs an
//! in-process SSH server that refuses shells, terminals and commands, and drives the real
//! Session path (`session::ssh::spawn` with `files_only`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use russh::server::{self, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::sync::Mutex;

use komando::session::{EventProxy, GridSize, Prompt, SessionEvent, Status, new_term};
use komando::vault::Secret;

#[path = "support/ssh_server.rs"]
mod ssh_server;

const PASSWORD: &str = "secret";

/// An SFTP-only server: like sshd with `ForceCommand internal-sftp`, it turns down shells,
/// terminals and commands, and notes whether one was asked for.
#[derive(Clone, Default)]
struct SftpOnly {
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    asked_for_shell: Arc<AtomicBool>,
}

impl server::Server for SftpOnly {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        self.clone()
    }
}

impl server::Handler for SftpOnly {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<server::Auth, Self::Error> {
        Ok(if password == PASSWORD { server::Auth::Accept } else { server::Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match self.channels.lock().await.remove(&id) {
            Some(channel) if name == "sftp" => {
                session.channel_success(id)?;
                russh_sftp::server::run(channel.into_stream(), Home).await;
            }
            _ => session.channel_failure(id)?,
        }
        Ok(())
    }

    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.asked_for_shell.store(true, Ordering::Relaxed);
        session.channel_failure(id)?;
        Ok(())
    }

    async fn shell_request(&mut self, id: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        self.asked_for_shell.store(true, Ordering::Relaxed);
        session.channel_failure(id)?;
        Ok(())
    }

    /// Komando asks `id` once SFTP is up; this server runs no commands.
    async fn exec_request(&mut self, id: ChannelId, _: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        session.channel_failure(id)?;
        if let Some(channel) = self.channels.lock().await.remove(&id) {
            let _ = channel.close().await;
        }
        Ok(())
    }
}

/// An SFTP server that only knows its home folder, `/srv/backups`.
struct Home;

impl russh_sftp::server::Handler for Home {
    type Error = russh_sftp::protocol::StatusCode;

    fn unimplemented(&self) -> Self::Error {
        russh_sftp::protocol::StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, _: String) -> Result<russh_sftp::protocol::Name, Self::Error> {
        Ok(russh_sftp::protocol::Name { id, files: vec![russh_sftp::protocol::File::dummy("/srv/backups")] })
    }
}

#[test]
fn a_files_session_signs_in_without_a_shell_and_opens_sftp() {
    let server = SftpOnly::default();
    let config = server::Config { methods: MethodSet::from(&[MethodKind::Password][..]), ..ssh_server::config(11) };
    let (port, _runtime) = ssh_server::start(server.clone(), config, 1);

    let dir = std::env::temp_dir().join(format!("komando-files-only-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
    let (tx, mut events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    let term = new_term(size, 1000, proxy.clone());
    let hop = komando::session::ssh::Hop {
        name: "backups".into(),
        address: "127.0.0.1".into(),
        port,
        user: Some("alice".into()),
        secret: Some(Secret::Password { password: PASSWORD.into() }),
    };
    let target = komando::session::ssh::Target {
        hops: vec![hop],
        known_hosts: dir.join("known_hosts"),
        files_only: true,
        ..Default::default()
    };
    let sink = komando::session::ssh::spawn(target, size, term, proxy);

    // Connected, trusting the new Host Key on the way.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "timed out connecting");
        let Ok(event) = events.try_recv() else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        match event {
            SessionEvent::Prompt(Prompt::HostKey { reply, .. }) => {
                let _ = reply.send(true);
            }
            SessionEvent::Status(Status::Connected) => break,
            SessionEvent::Status(Status::Disconnected(reason)) => panic!("ended before connecting: {reason}"),
            _ => {}
        }
    }

    let answer = sink.open_sftp().expect("a Files Session opens SFTP");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let remote = runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(20), answer).await })
        .expect("SFTP opened in time")
        .expect("the Session answered")
        .expect("SFTP started");
    assert_eq!(remote.home, "/srv/backups");
    assert!(!server.asked_for_shell.load(Ordering::Relaxed), "a Files Session never asks for a shell or a terminal");

    // Closing it ends the connection.
    sink.close();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "timed out closing");
        match events.try_recv() {
            Ok(SessionEvent::Status(Status::Disconnected(_))) => break,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
