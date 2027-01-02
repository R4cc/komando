//! Signing in to servers that don't take a plain password: keyboard-interactive only, as
//! network gear with RADIUS or TACACS+ often is, and a password followed by a one-time code.
//! Each test runs an in-process SSH server and drives the real Session path
//! (`session::ssh::spawn`), answering its questions the way a person would.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use russh::server::{self, Msg, Response, Session};
use russh::{Channel, MethodKind, MethodSet};

use komando::session::{Answer, EventProxy, GridSize, HopStep, Prompt, Remembered, SessionEvent, Status, new_term};
use komando::policy::Policy;
use komando::vault::Secret;

#[path = "support/ssh_server.rs"]
mod ssh_server;

const PASSWORD: &str = "secret";
const CODE: &str = "123456";

#[derive(Clone, Copy)]
enum Mode {
    /// Takes only keyboard-interactive, asking "Password:", like a switch signing in through
    /// RADIUS.
    Interactive,
    /// A password, then a one-time code by keyboard-interactive.
    PasswordThenCode,
    /// Asks for the password and then the code in one keyboard-interactive try, and says only
    /// at the end whether both were right, as PAM does.
    PasswordAndCode,
    /// Hangs up on a password, like sshd after too many wrong ones or while restarting.
    HangsUp,
    /// Keys only.
    KeysOnly,
    /// Offers keyboard-interactive before the password but turns it down without a question,
    /// like sshd with it switched on and no PAM behind it.
    EmptyInteractiveThenPassword,
}

#[derive(Clone)]
struct TestServer {
    mode: Mode,
    /// Whether the password given in this try was right, in [`Mode::PasswordAndCode`].
    password: Option<bool>,
}

impl server::Server for TestServer {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        self.clone()
    }
}

impl server::Handler for TestServer {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<server::Auth, Self::Error> {
        Ok(match self.mode {
            Mode::HangsUp => return Err(russh::Error::Disconnect),
            Mode::EmptyInteractiveThenPassword if password == PASSWORD => server::Auth::Accept,
            Mode::PasswordThenCode if password == PASSWORD => server::Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: true,
            },
            _ => server::Auth::reject(),
        })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _: &str,
        _: &str,
        response: Option<Response<'a>>,
    ) -> Result<server::Auth, Self::Error> {
        if let Mode::PasswordAndCode = self.mode {
            let ask = |question: &'static str| server::Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Borrowed(question), false)]),
            };
            let answer = response.and_then(|mut answers| answers.next());
            return Ok(match (answer.as_deref(), self.password) {
                (None, _) => {
                    self.password = None;
                    ask("Password: ")
                }
                (Some(answer), None) => {
                    self.password = Some(answer == PASSWORD.as_bytes());
                    ask("Verification code: ")
                }
                (Some(answer), Some(true)) if answer == CODE.as_bytes() => server::Auth::Accept,
                _ => server::Auth::reject(),
            });
        }
        let (question, instructions, expected) = match self.mode {
            Mode::Interactive => ("Password: ", "", PASSWORD),
            Mode::PasswordThenCode => ("Verification code: ", "Enter the code from your app.", CODE),
            _ => return Ok(server::Auth::reject()),
        };
        Ok(match response {
            None => server::Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(instructions),
                prompts: Cow::Owned(vec![(Cow::Borrowed(question), false)]),
            },
            Some(mut answers) => {
                let answer = answers.next();
                if answer.as_deref() == Some(expected.as_bytes()) { server::Auth::Accept } else { server::Auth::reject() }
            }
        })
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
}

/// The seed of the server's host key.
const HOST_KEY_SEED: u8 = 9;

/// The server's host key.
fn host_key() -> russh::keys::PrivateKey {
    ssh_server::key(HOST_KEY_SEED)
}

/// Starts a server on its own runtime and returns its port.
fn start(mode: Mode) -> (u16, tokio::runtime::Runtime) {
    start_with(mode, vec![])
}

/// A server that also has the host `certificates`.
fn start_with(mode: Mode, certificates: Vec<russh::keys::Certificate>) -> (u16, tokio::runtime::Runtime) {
    let methods: &[MethodKind] = match mode {
        Mode::Interactive | Mode::PasswordAndCode => &[MethodKind::KeyboardInteractive],
        Mode::HangsUp => &[MethodKind::Password],
        Mode::PasswordThenCode => &[MethodKind::Password],
        Mode::KeysOnly => &[MethodKind::PublicKey],
        Mode::EmptyInteractiveThenPassword => &[MethodKind::KeyboardInteractive, MethodKind::Password],
    };
    let config = server::Config { certificates, methods: MethodSet::from(methods), ..ssh_server::config(HOST_KEY_SEED) };
    ssh_server::start(TestServer { mode, password: None }, config, 1)
}

/// A question the Session asked: its label, whether it was hidden, the "Remember" box, and
/// the error shown with it.
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    label: String,
    secret: bool,
    remember: Option<bool>,
    error: Option<String>,
}

/// How signing in went.
struct Outcome {
    asked: Vec<Asked>,
    signed_in: bool,
    remembered: Option<String>,
    /// Why the session ended, if it did before signing in.
    ended: Option<String>,
    /// The Host Key question came up (and was answered with Trust).
    host_key_asked: bool,
    /// The algorithms the question about outdated encryption named, if it came up.
    outdated_asked: Option<Vec<String>>,
}

/// What a sign-in starts from, beyond the server and the answers.
#[derive(Default)]
struct Setup<'a> {
    /// What Komando's known_hosts holds.
    known_hosts: &'a str,
    policy: Policy,
    /// "Connect anyway" to outdated encryption, rather than "Don't connect".
    allow_outdated: bool,
    /// Connect again with what the first connection left behind; the second one's outcome counts.
    twice: bool,
}

/// Signs in to the server on `port` as alice, answering its questions in turn with `answers`
/// (the text, and whether "Remember" is ticked).
fn sign_in(name: &str, port: u16, secret: Option<Secret>, answers: &[(&str, bool)]) -> Outcome {
    sign_in_trusting(name, port, secret, answers, "")
}

/// As `sign_in`, with Komando's known_hosts holding `known_hosts` first.
fn sign_in_trusting(name: &str, port: u16, secret: Option<Secret>, answers: &[(&str, bool)], known_hosts: &str) -> Outcome {
    sign_in_with(name, port, secret, answers, Setup { known_hosts, ..Default::default() })
}

fn sign_in_with(name: &str, port: u16, secret: Option<Secret>, answers: &[(&str, bool)], setup: Setup) -> Outcome {
    let dir = std::env::temp_dir().join(format!("komando-sign-in-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("known_hosts"), setup.known_hosts).unwrap();
    if setup.twice {
        assert!(connect(&dir, port, secret.clone(), answers, &setup).signed_in, "the first connection");
    }
    let outcome = connect(&dir, port, secret, answers, &setup);
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

fn connect(dir: &std::path::Path, port: u16, secret: Option<Secret>, answers: &[(&str, bool)], setup: &Setup) -> Outcome {
    let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
    let (tx, mut events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    let term = new_term(size, 1000, proxy.clone());
    let hop = komando::session::ssh::Hop {
        name: "switch".into(),
        address: "127.0.0.1".into(),
        port,
        user: Some("alice".into()),
        secret,
    };
    let target = komando::session::ssh::Target { hops: vec![hop], known_hosts: dir.join("known_hosts"), policy: setup.policy, ..Default::default() };
    let sink = komando::session::ssh::spawn(target, size, term, proxy);
    let mut outcome = Outcome { asked: vec![], signed_in: false, remembered: None, ended: None, host_key_asked: false, outdated_asked: None };
    let mut answers = answers.iter();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !outcome.signed_in && outcome.ended.is_none() {
        assert!(Instant::now() < deadline, "timed out; asked so far: {:?}", outcome.asked);
        let Ok(event) = events.try_recv() else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        match event {
            SessionEvent::Prompt(Prompt::HostKey { reply, .. }) => {
                outcome.host_key_asked = true;
                let _ = reply.send(true);
            }
            SessionEvent::Prompt(Prompt::HostKeyChanged { reply, .. }) => {
                outcome.host_key_asked = true;
                let _ = reply.send(true);
            }
            SessionEvent::Prompt(Prompt::Outdated { algorithms, reply }) => {
                outcome.outdated_asked = Some(algorithms);
                let _ = reply.send(setup.allow_outdated);
            }
            SessionEvent::Prompt(Prompt::Input { label, secret, remember, error, reply }) => {
                outcome.asked.push(Asked { label, secret, remember, error });
                let answer = answers.next().map(|(value, remember)| Answer { value: zeroize::Zeroizing::new(value.to_string()), remember: *remember });
                let _ = reply.send(answer);
            }
            SessionEvent::Remember { what: Remembered::Password(password), .. } => outcome.remembered = Some(password.to_string()),
            SessionEvent::Hop { step: HopStep::Done, .. } => outcome.signed_in = true,
            SessionEvent::Status(Status::Disconnected(reason)) => outcome.ended = Some(reason),
            _ => {}
        }
    }
    sink.close();
    outcome
}

fn password_question(error: Option<&str>, remember: bool) -> Asked {
    Asked {
        label: "Password for alice@127.0.0.1".into(),
        secret: true,
        remember: Some(remember),
        error: error.map(str::to_string),
    }
}

/// Regression: a session closed while it was connecting signed in all the same, with the saved
/// password, and only then noticed.
#[test]
fn closing_while_connecting_sends_no_password() {
    /// Takes its time to say which methods it takes, and notes each password it gets.
    #[derive(Clone)]
    struct SlowServer(std::sync::mpsc::Sender<()>);
    impl server::Server for SlowServer {
        type Handler = Self;
        fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
            self.clone()
        }
    }
    impl server::Handler for SlowServer {
        type Error = russh::Error;
        async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
            tokio::time::sleep(Duration::from_millis(500)).await;
            Ok(server::Auth::reject())
        }
        async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
            let _ = self.0.send(());
            Ok(server::Auth::Accept)
        }
    }
    let (noted, passwords) = std::sync::mpsc::channel();
    let (port, _server) = ssh_server::start(SlowServer(noted), ssh_server::config(HOST_KEY_SEED), 1);

    let dir = std::env::temp_dir().join(format!("komando-sign-in-closed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let size = GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 };
    let (tx, mut events) = futures::channel::mpsc::unbounded();
    let proxy = EventProxy::new(tx);
    let term = new_term(size, 1000, proxy.clone());
    let hop = komando::session::ssh::Hop {
        name: "switch".into(),
        address: "127.0.0.1".into(),
        port,
        user: Some("alice".into()),
        secret: Some(Secret::Password { password: PASSWORD.into() }),
    };
    let target = komando::session::ssh::Target { hops: vec![hop], known_hosts: dir.join("known_hosts"), ..Default::default() };
    let sink = komando::session::ssh::spawn(target, size, term, proxy);
    let deadline = Instant::now() + Duration::from_secs(10);
    let ended = loop {
        assert!(Instant::now() < deadline, "timed out");
        match events.try_recv() {
            Ok(SessionEvent::Prompt(Prompt::HostKey { reply, .. })) => {
                let _ = reply.send(true);
            }
            Ok(SessionEvent::Hop { step: HopStep::SigningIn, .. }) => sink.close(),
            Ok(SessionEvent::Status(Status::Disconnected(reason))) => break reason,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert_eq!(ended, komando::session::CLOSED_BY_USER);
    assert!(passwords.recv_timeout(Duration::from_secs(1)).is_err(), "the password was sent after closing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keyboard_interactive_takes_the_saved_password() {
    let (port, _server) = start(Mode::Interactive);
    let outcome = sign_in("saved", port, Some(Secret::Password { password: PASSWORD.into() }), &[]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.asked, []);
}

#[test]
fn keyboard_interactive_asks_for_the_password_like_the_password_method() {
    let (port, _server) = start(Mode::Interactive);
    let outcome = sign_in("typed", port, None, &[("wrong", false), (PASSWORD, true)]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.asked, [password_question(None, false), password_question(Some("Wrong password. Try again."), false)]);
    assert_eq!(outcome.remembered.as_deref(), Some(PASSWORD), "the ticked password is saved");
}

#[test]
fn keyboard_interactive_asks_again_after_a_rejected_saved_password() {
    let (port, _server) = start(Mode::Interactive);
    let outcome = sign_in("stale", port, Some(Secret::Password { password: "old".into() }), &[(PASSWORD, false)]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.asked, [password_question(Some("The saved password was rejected."), false)]);
    assert_eq!(outcome.remembered, None);
}

#[test]
fn keyboard_interactive_gives_up_after_three_wrong_passwords() {
    let (port, _server) = start(Mode::Interactive);
    let outcome = sign_in("wrong", port, None, &[("a", false), ("b", false), ("c", false), ("d", false)]);
    assert!(!outcome.signed_in);
    assert_eq!(outcome.asked.len(), 3);
    assert!(outcome.ended.is_some_and(|reason| reason.contains("Authentication failed")));
}

#[test]
fn keyboard_interactive_without_a_question_falls_back_to_the_password() {
    let (port, _server) = start(Mode::EmptyInteractiveThenPassword);
    let outcome = sign_in("empty", port, Some(Secret::Password { password: PASSWORD.into() }), &[]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.asked, []);
}

#[test]
fn a_password_then_a_one_time_code() {
    let (port, _server) = start(Mode::PasswordThenCode);
    let outcome = sign_in("code", port, Some(Secret::Password { password: PASSWORD.into() }), &[(CODE, false)]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    let code = Asked { label: "alice@127.0.0.1 asks: Verification code".into(), secret: true, remember: None, error: None };
    assert_eq!(outcome.asked, [code]);
}

fn code_question(error: Option<&str>) -> Asked {
    Asked {
        label: "alice@127.0.0.1 asks: Verification code".into(),
        secret: true,
        remember: None,
        error: error.map(str::to_string),
    }
}

/// A mistyped code is no reason to ask for the saved password.
#[test]
fn a_mistyped_code_leaves_the_saved_password_in_use() {
    let (port, _server) = start(Mode::PasswordAndCode);
    let outcome = sign_in("mistyped-code", port, saved_password(), &[("000000", false), (CODE, false)]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.asked, [code_question(None), code_question(Some("Not accepted. Try again."))]);
}

/// The server doesn't say which of the two was wrong, so an old saved password is asked for in the end.
#[test]
fn an_old_saved_password_beside_a_code_is_asked_for() {
    let (port, _server) = start(Mode::PasswordAndCode);
    let old = Some(Secret::Password { password: "old".into() });
    let outcome = sign_in("old-password-code", port, old, &[(CODE, false), (CODE, false), (PASSWORD, false), (CODE, false)]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    let again = Some("Not accepted. Try again.");
    assert_eq!(outcome.asked, [code_question(None), code_question(again), password_question(again, false), code_question(None)]);
}

/// Nothing can be asked of a server that hung up, so the password isn't asked for again.
#[test]
fn a_server_that_hangs_up_while_signing_in_ends_the_session() {
    let (port, _server) = start(Mode::HangsUp);
    let outcome = sign_in("hangs-up", port, saved_password(), &[(PASSWORD, false)]);
    assert_eq!(outcome.asked, []);
    assert_eq!(outcome.ended.as_deref(), Some("127.0.0.1 closed the connection while signing in."));
}

#[test]
fn a_server_without_passwords_says_what_it_takes() {
    let (port, _server) = start(Mode::KeysOnly);
    let outcome = sign_in("keys", port, None, &[]);
    assert!(!outcome.signed_in);
    assert_eq!(outcome.asked, []);
    let reason = outcome.ended.unwrap();
    assert!(reason.contains("takes no password, only: publickey"), "{reason}");
}

/// A host certificate for the test server's key, signed by the authority with `ca_seed`.
fn host_certificate(ca_seed: u8, principal: &str) -> (russh::keys::Certificate, String) {
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    let ca = ssh_server::key(ca_seed);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let mut builder = Builder::new([1u8; 16], host_key().public_key().key_data().clone(), now - 60, now + 3600).unwrap();
    builder.cert_type(CertType::Host).unwrap();
    builder.valid_principal(principal).unwrap();
    (builder.sign(&ca).unwrap(), ca.public_key().to_openssh().unwrap())
}

#[test]
fn a_host_certificate_from_a_trusted_authority_is_trusted_without_asking() {
    let (cert, ca) = host_certificate(21, "127.0.0.1");
    let (port, _server) = start_with(Mode::Interactive, vec![cert]);
    let trusted = format!("@cert-authority [127.0.0.1]:{port} {ca}\n");
    let outcome = sign_in_trusting("cert", port, None, &[(PASSWORD, false)], &trusted);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert!(!outcome.host_key_asked);
}

#[test]
fn a_host_certificate_for_another_host_is_refused() {
    let (cert, ca) = host_certificate(21, "db.example.com");
    let (port, _server) = start_with(Mode::Interactive, vec![cert]);
    let trusted = format!("@cert-authority [127.0.0.1]:{port} {ca}\n");
    let outcome = sign_in_trusting("cert-other", port, None, &[(PASSWORD, false)], &trusted);
    assert!(!outcome.signed_in);
    let reason = outcome.ended.unwrap();
    assert!(reason.contains("can't be trusted: it is for db.example.com, not 127.0.0.1"), "{reason}");
}

#[test]
fn without_an_authority_a_host_with_a_certificate_is_asked_about_as_before() {
    let (cert, _) = host_certificate(21, "127.0.0.1");
    let (port, _server) = start_with(Mode::Interactive, vec![cert]);
    let outcome = sign_in("cert-none", port, None, &[(PASSWORD, false)]);
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert!(outcome.host_key_asked);
}

/// Security regression: a host key listed on an `@revoked` line is refused outright, without
/// the Host Key question a user could answer with Trust.
#[test]
fn a_revoked_host_key_is_refused_without_asking() {
    let (port, _server) = start(Mode::Interactive);
    let revoked = format!("@revoked * {}\n", host_key().public_key().to_openssh().unwrap());
    let outcome = sign_in_trusting("revoked", port, None, &[(PASSWORD, false)], &revoked);
    assert!(!outcome.signed_in);
    assert!(!outcome.host_key_asked, "a revoked key must not be offered for trust");
    let reason = outcome.ended.unwrap();
    assert!(reason.contains("marked @revoked"), "{reason}");
}

/// Security regression: a revoked key isn't trusted through a host certificate either, and a
/// revoked authority vouches for nothing.
#[test]
fn revoked_keys_and_authorities_are_not_trusted_through_certificates() {
    let (cert, ca) = host_certificate(21, "127.0.0.1");
    let (port, _server) = start_with(Mode::Interactive, vec![cert]);
    let host = host_key().public_key().to_openssh().unwrap();
    let trusted = format!("@cert-authority [127.0.0.1]:{port} {ca}\n@revoked * {host}\n");
    let outcome = sign_in_trusting("revoked-cert-key", port, None, &[(PASSWORD, false)], &trusted);
    assert!(!outcome.signed_in);
    assert!(!outcome.host_key_asked);
    let reason = outcome.ended.unwrap();
    assert!(reason.contains("marked @revoked"), "{reason}");

    let (cert, ca) = host_certificate(22, "127.0.0.1");
    let (port, _server) = start_with(Mode::Interactive, vec![cert]);
    let trusted = format!("@cert-authority [127.0.0.1]:{port} {ca}\n@revoked * {ca}\n");
    let outcome = sign_in_trusting("revoked-ca", port, None, &[(PASSWORD, false)], &trusted);
    // Only the plain host key is left, asked about as on a first connection.
    assert!(outcome.host_key_asked, "a revoked authority must not vouch for the host");
}

/// A server that knows nothing newer than the oldest network gear does.
fn start_outdated() -> (u16, tokio::runtime::Runtime) {
    let preferred = russh::Preferred {
        kex: Cow::Borrowed(&[russh::kex::DH_G1_SHA1]),
        cipher: Cow::Borrowed(&[russh::cipher::AES_128_CBC]),
        mac: Cow::Borrowed(&[russh::mac::HMAC_SHA1]),
        ..Default::default()
    };
    let config = server::Config { preferred, methods: MethodSet::from(&[MethodKind::KeyboardInteractive][..]), ..ssh_server::config(HOST_KEY_SEED) };
    ssh_server::start(TestServer { mode: Mode::Interactive, password: None }, config, 1)
}

fn saved_password() -> Option<Secret> {
    Some(Secret::Password { password: PASSWORD.into() })
}

#[test]
fn outdated_encryption_is_asked_about_before_it_is_used() {
    let (port, _server) = start_outdated();
    let outcome = sign_in_with("outdated-yes", port, saved_password(), &[], Setup { allow_outdated: true, ..Default::default() });
    assert_eq!(outcome.outdated_asked.as_deref(), Some(&["diffie-hellman-group1-sha1".to_string()][..]));
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);

    let outcome = sign_in_with("outdated-no", port, saved_password(), &[], Setup::default());
    assert!(outcome.outdated_asked.is_some());
    assert!(!outcome.signed_in && !outcome.host_key_asked, "nothing more happens on that connection");
    assert!(outcome.ended.unwrap().contains("outdated encryption"));
}

#[test]
fn a_server_allowed_outdated_encryption_is_not_asked_about_again() {
    let (port, _server) = start_outdated();
    let outcome = sign_in_with("outdated-again", port, saved_password(), &[], Setup { allow_outdated: true, twice: true, ..Default::default() });
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.outdated_asked, None);
}

#[test]
fn a_server_with_modern_encryption_is_never_asked_about() {
    let (port, _server) = start(Mode::Interactive);
    let outcome = sign_in("modern", port, saved_password(), &[]);
    assert!(outcome.signed_in);
    assert_eq!(outcome.outdated_asked, None);
}

#[test]
fn a_policy_rules_out_outdated_encryption_without_a_question() {
    let (port, _server) = start_outdated();
    let policy = Policy { disable_outdated_ssh: true, ..Policy::default() };
    let outcome = sign_in_with("outdated-policy", port, saved_password(), &[], Setup { policy, allow_outdated: true, ..Default::default() });
    assert_eq!(outcome.outdated_asked, None);
    assert!(outcome.ended.unwrap().contains("your organization doesn't allow"));
}

/// The known_hosts line that trusts `key` for the server on `port`.
fn trusted(port: u16, key: &russh::keys::PrivateKey) -> String {
    format!("[127.0.0.1]:{port} {}\n", key.public_key().to_openssh().unwrap())
}

#[test]
fn a_policy_keeps_a_changed_host_key_from_being_trusted() {
    let (port, _server) = start(Mode::Interactive);
    let policy = Policy { disable_changed_host_keys: true, ..Policy::default() };
    let another = trusted(port, &ssh_server::key(HOST_KEY_SEED + 1));
    // Another key of a type not trusted yet is the same trick.
    let ecdsa = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ecdsa { curve: russh::keys::EcdsaCurve::NistP256 }).unwrap();
    for (name, known_hosts) in [("changed", another.clone()), ("other-type", trusted(port, &ecdsa))] {
        let outcome = sign_in_with(name, port, saved_password(), &[], Setup { known_hosts: &known_hosts, policy, ..Default::default() });
        assert!(!outcome.host_key_asked && !outcome.signed_in, "{name}");
        let ended = outcome.ended.unwrap();
        assert!(ended.contains("your organization doesn't allow trusting a new one"), "{name}: {ended}");
    }
    let outcome = sign_in_with("changed-free", port, saved_password(), &[], Setup { known_hosts: &another, ..Default::default() });
    assert!(outcome.host_key_asked && outcome.signed_in, "without the policy the user decides");
    let outcome = sign_in_with("first", port, saved_password(), &[], Setup { policy, ..Default::default() });
    assert!(outcome.host_key_asked && outcome.signed_in, "a new server can still be trusted");
}

/// A server that got an Ed25519 key after its ECDSA key was trusted: under the policy the
/// trusted key is asked for, or the server would be locked out.
#[test]
fn under_the_policy_the_trusted_type_of_host_key_is_asked_for() {
    let ecdsa = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ecdsa { curve: russh::keys::EcdsaCurve::NistP256 }).unwrap();
    let mut config = server::Config { methods: MethodSet::from(&[MethodKind::KeyboardInteractive][..]), ..ssh_server::config(HOST_KEY_SEED) };
    config.keys.push(ecdsa.clone());
    let (port, _server) = ssh_server::start(TestServer { mode: Mode::Interactive, password: None }, config, 1);
    let policy = Policy { disable_changed_host_keys: true, ..Policy::default() };
    let known_hosts = trusted(port, &ecdsa);
    let outcome = sign_in_with("two-keys", port, saved_password(), &[], Setup { known_hosts: &known_hosts, policy, ..Default::default() });
    assert!(outcome.signed_in && !outcome.host_key_asked, "ended: {:?}", outcome.ended);
}

#[test]
fn a_policy_against_saved_passwords_takes_the_remember_box_away() {
    let (port, _server) = start(Mode::Interactive);
    let policy = Policy { disable_saved_passwords: true, ..Policy::default() };
    let outcome = sign_in_with("no-remember", port, None, &[(PASSWORD, true)], Setup { policy, ..Default::default() });
    assert!(outcome.signed_in, "ended: {:?}", outcome.ended);
    assert_eq!(outcome.asked, [Asked { remember: None, ..password_question(None, false) }]);
    assert_eq!(outcome.remembered, None);
}
