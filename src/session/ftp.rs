//! FTP Sessions (ADR 0023): a Host's files over FTPS or FTP, in a Files browser like a Files
//! Session's. Its terminal shows the connection log until it has signed in: where it
//! connects, the server's certificate, the sign-in.
//!
//! The Session signs in once, asking for what it doesn't have saved, and hands its Files
//! browser the signed-in server; the browser's connections reuse that sign-in (see
//! `sftp::ftp`). Like a Telnet Session it connects straight to the Host's address, not through
//! its Jump Hosts.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use futures::channel::oneshot;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use super::ssh::{ConnectLog, LogKind};
use super::{CLOSED_BY_USER, EventProxy, InputSink, Prompt, Remembered, SessionEvent, SharedTerm, Status};
use crate::sftp::ftp::tls::{self, Known, Tls};
use crate::sftp::ftp::{self, Features, Ftp, Login, Refusal, Server, Stream};

/// What the Session's task is asked to do.
pub enum Command {
    /// The Files browser's way to the server, once signed in.
    OpenFiles(oneshot::Sender<Result<crate::sftp::Remote>>),
    Close,
    /// End without a word: a new connection is taking this Session over (Reconnect).
    Replace,
}

/// Everything a connection needs, resolved on the UI thread before it starts.
pub struct Target {
    pub name: String,
    pub address: String,
    pub port: u16,
    /// Explicit FTPS; plain FTP when off.
    pub tls: bool,
    /// Who signs in: asked when `None`.
    pub user: Option<String>,
    /// The saved password: asked when `None` (except for anonymous sign-ins).
    pub password: Option<Zeroizing<String>>,
    /// The store of trusted certificates (`tls::FILE`).
    pub certificates: PathBuf,
    /// The Host has Jump Hosts, which FTP doesn't go through: the log says so.
    pub skips_jump_hosts: bool,
    /// A typed password may be kept in the Vault: not where a policy rules it out.
    pub save_password: bool,
}

/// How the loop ends on `Command::Replace`.
const REPLACED: &str = "Replaced by a new connection.";

/// The reason when the user canceled a question.
const CANCELED: &str = super::SIGN_IN_CANCELED;

/// What an anonymous sign-in gives as its password: by custom an email address, which servers
/// don't check.
const ANONYMOUS_PASSWORD: &str = "anonymous@";

/// Users that sign in without a password of their own.
fn is_anonymous(user: &str) -> bool {
    user.eq_ignore_ascii_case("anonymous") || user.eq_ignore_ascii_case("ftp")
}

pub fn spawn(target: Target, term: SharedTerm, proxy: EventProxy) -> InputSink {
    let (tx, rx) = mpsc::unbounded_channel();
    let sink = InputSink::Ftp(tx);
    super::ssh::runtime().spawn(async move {
        proxy.send(SessionEvent::Status(Status::Connecting));
        let tag = if target.tls { "FTPS" } else { "FTP" };
        let log = ConnectLog::new(term, proxy.clone()).tagged(tag);
        let (reason, kind) = match run(target, &proxy, &log, rx).await {
            Ok(reason) if reason == REPLACED => return,
            Ok(reason) => (reason, LogKind::Step),
            Err(err) => {
                let reason = format!("{err:#}");
                if !log.is_shell_open() {
                    // Closing a sign-in question is the user's choice, not a failure.
                    let canceled = reason.ends_with(super::SIGN_IN_CANCELED);
                    log.line(if canceled { LogKind::Step } else { LogKind::Fail }, &reason);
                }
                (reason, LogKind::Fail)
            }
        };
        if log.is_shell_open() {
            log.ended(kind, &reason);
            log.line(LogKind::Step, "Press Enter to reconnect");
        } else if kind == LogKind::Fail {
            log.line(LogKind::Step, "Press Enter to retry");
        } else {
            log.line(kind, &format!("Disconnected: {reason}"));
            log.line(LogKind::Step, "Press Enter to reconnect");
        }
        proxy.send(SessionEvent::Status(Status::Disconnected(reason)));
    });
    sink
}

/// Why the Session ended: a reason for an end the user asked for, an error for a failure.
async fn run(target: Target, proxy: &EventProxy, log: &ConnectLog, mut commands: mpsc::UnboundedReceiver<Command>) -> Result<String> {
    let at = format!("{}:{}", target.address, target.port);
    let described = if target.name.is_empty() || target.name == target.address { at.clone() } else { format!("{} ({at})", target.name) };
    log.line(LogKind::Step, &format!("Connecting to {described}"));
    if target.skips_jump_hosts {
        log.line(LogKind::Warn, "FTP connects straight to the host: its jump hosts are for SSH only");
    }
    let ftp = tokio::select! {
        signed_in = sign_in(&target, proxy, log) => Arc::new(signed_in?),
        // Closed or replaced while connecting or asking.
        ended = until_ended(&mut commands) => return Ok(ended),
    };
    log.clear();
    log.shell_opened();
    proxy.send(SessionEvent::Status(Status::Connected));
    loop {
        match commands.recv().await {
            Some(Command::OpenFiles(reply)) => {
                let _ = reply.send(Ok(crate::sftp::Remote::ftp(ftp.clone())));
            }
            Some(Command::Replace) => return Ok(REPLACED.to_string()),
            Some(Command::Close) | None => return Ok(CLOSED_BY_USER.to_string()),
        }
    }
}

/// Wait for the Session to be closed or replaced, answering the browser that it isn't ready.
async fn until_ended(commands: &mut mpsc::UnboundedReceiver<Command>) -> String {
    loop {
        match commands.recv().await {
            Some(Command::Replace) => return REPLACED.to_string(),
            Some(Command::Close) | None => return CLOSED_BY_USER.to_string(),
            Some(Command::OpenFiles(reply)) => {
                let _ = reply.send(Err(anyhow!("The session isn't signed in yet.")));
            }
        }
    }
}

/// Connect and sign in, asking for the user name, the password and whether to trust the
/// certificate as needed. A refused sign-in asks again, on a new connection: many servers
/// close the connection after a wrong password.
async fn sign_in(target: &Target, proxy: &EventProxy, log: &ConnectLog) -> Result<Ftp> {
    let mut server = Server { address: target.address.clone(), port: target.port, tls: None };
    if target.tls {
        // A store that can't be read trusts nothing: the certificate is then shown as new or
        // changed (`check` fails on it before anything is trusted), and the user decides.
        let trusted = tls::trusted(&target.certificates, &server.at()).ok().flatten();
        server.tls = Some(Tls::new(trusted).map_err(|err| anyhow!("Couldn't set up TLS: {err}"))?);
    }
    let mut stream = connect(target, &mut server, proxy, log).await?;
    if server.tls.is_some() {
        log.line(LogKind::Good, "Encrypted (TLS)");
    } else {
        log.line(LogKind::Warn, "Not encrypted: the password and the files cross the network as they are");
    }
    // Unanswered: that connection isn't used to sign in (a late answer would be taken for
    // the sign-in's), and the server is browsed as one that can't do more.
    let (features, fresh) = match Features::ask(&mut stream).await {
        Ok(features) => (features, Some(stream)),
        Err(_) => (Features::default(), None),
    };
    let mut user = target.user.clone().filter(|u| !u.trim().is_empty());
    let mut password = target.password.clone();
    let (mut typed_user, mut typed_password) = (false, false);
    let mut remember = false;
    let mut error = None;
    let mut fresh = fresh;
    // The anonymous password was refused: one typed in is asked for, if the name is again.
    let mut tried_anonymous = false;
    loop {
        let name = match &user {
            Some(name) => name.clone(),
            None => {
                let label = format!("User name for {}", target.address);
                let answer = ask(proxy, &label, false, Some(remember), error.take()).await.ok_or_else(|| anyhow!(CANCELED))?;
                remember = answer.remember;
                typed_user = true;
                let name = answer.value.trim().to_string();
                user = Some(name.clone());
                name
            }
        };
        let fallback = password.is_none() && is_anonymous(&name) && !tried_anonymous;
        let secret = match &password {
            Some(secret) => secret.clone(),
            None if fallback => Zeroizing::new(ANONYMOUS_PASSWORD.to_string()),
            None => {
                let label = format!("Password for {name}@{}", target.address);
                let can_remember = target.save_password.then_some(remember);
                let answer = ask(proxy, &label, true, can_remember, error.take()).await.ok_or_else(|| anyhow!(CANCELED))?;
                // Without the box, the tick for the user name stays.
                if target.save_password {
                    remember = answer.remember;
                }
                typed_password = true;
                password = Some(answer.value.clone());
                answer.value
            }
        };
        // The connection opened before asking may have been closed while the user typed.
        let waited = fresh.is_some();
        let mut stream = match fresh.take() {
            Some(stream) => stream,
            None => connect(target, &mut server, proxy, log).await?,
        };
        log.line(LogKind::Step, &format!("Signing in as {name}"));
        let login = Login { user: name.clone(), password: secret };
        match ftp::sign_in(&mut stream, &login, &features).await {
            Ok(()) => {
                log.line(LogKind::Good, "Signed in");
                let at = super::SignedInAt { address: target.address.clone(), port: target.port };
                if remember && typed_user {
                    proxy.send(SessionEvent::Remember { hop: 0, at: at.clone(), what: Remembered::User(name) });
                }
                if remember && typed_password && target.save_password {
                    proxy.send(SessionEvent::Remember { hop: 0, at, what: Remembered::Password(login.password.clone()) });
                }
                return Ok(Ftp::new(server, login, features, stream).await);
            }
            Err(Refusal::SignIn(said)) => {
                log.line(LogKind::Fail, &format!("Sign-in refused: {said}"));
                tried_anonymous |= fallback;
                error = Some(if typed_password || password.is_none() {
                    format!("The server refused the sign-in: {said}")
                } else {
                    format!("The saved password was refused: {said}")
                });
                password = None;
                typed_password = false;
                // A user name typed in may be what was wrong; a saved one is asked about in
                // Edit host…, not here.
                if typed_user || is_anonymous(&name) {
                    user = target.user.clone().filter(|u| !u.trim().is_empty() && !is_anonymous(u));
                    typed_user = false;
                }
            }
            Err(Refusal::Unreachable(_)) if waited && (typed_user || typed_password) => {
                log.line(LogKind::Step, "The server closed the connection while waiting: connecting again");
            }
            Err(err) => return Err(anyhow!("{err}")),
        }
    }
}

/// A new connection, TLS set up and its certificate trusted: one neither an authority nor
/// the trusted store vouches for is shown to the user, and the connection made again once
/// they trust it.
async fn connect(target: &Target, server: &mut Server, proxy: &EventProxy, log: &ConnectLog) -> Result<Stream> {
    loop {
        match ftp::connect(server).await {
            Ok(stream) => return Ok(stream),
            Err(Refusal::Untrusted(certificate)) => {
                let fingerprint = tls::fingerprint(&certificate);
                let known = tls::check(&target.certificates, &server.at(), &fingerprint)
                    .map_err(|err| anyhow!("Couldn't read the trusted certificates: {err}"))?;
                let previous = match known {
                    Known::Changed { previous } => Some(previous),
                    Known::New | Known::Trusted => None,
                };
                log.line(
                    LogKind::Warn,
                    if previous.is_some() { "The server's certificate changed" } else { "No certificate authority vouches for the server's certificate" },
                );
                let (reply, answer) = oneshot::channel();
                proxy.send(SessionEvent::Prompt(Prompt::Certificate { fingerprint: fingerprint.clone(), previous, reply }));
                if !answer.await.unwrap_or(false) {
                    return Err(anyhow!("The server's certificate wasn't trusted."));
                }
                tls::trust(&target.certificates, &server.at(), &fingerprint).map_err(|err| anyhow!("Couldn't save the trusted certificate: {err}"))?;
                log.line(LogKind::Good, "Certificate trusted");
                server.tls = Some(Tls::new(Some(fingerprint)).map_err(|err| anyhow!("Couldn't set up TLS: {err}"))?);
            }
            Err(Refusal::NoTls(said)) => {
                return Err(anyhow!(
                    "The server doesn't offer TLS ({said}). To connect anyway, unencrypted, switch off Require TLS under FTP in Edit host… → Sessions."
                ));
            }
            Err(err) => return Err(anyhow!("{err}")),
        }
    }
}

/// Ask the user. `None` when they canceled.
async fn ask(proxy: &EventProxy, label: &str, secret: bool, remember: Option<bool>, error: Option<String>) -> Option<super::Answer> {
    let (reply, answer) = oneshot::channel();
    proxy.send(SessionEvent::Prompt(Prompt::Input { label: label.into(), secret, remember, error, reply }));
    answer.await.ok().flatten()
}

#[cfg(test)]
mod tests;
