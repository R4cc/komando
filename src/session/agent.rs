//! The SSH Agent: signing in with keys it holds, and Agent Forwarding (see
//! docs/adr/0017-signing-in-with-the-ssh-agent.md).
//!
//! The agent keeps the private keys; Komando only asks it for the public halves and for
//! signatures. Keys that never leave a device (a YubiKey, Secretive's Secure Enclave keys) or
//! another program's vault (1Password, Bitwarden, KeePassXC) work the same as `ssh-agent`'s.

use anyhow::{Result, anyhow};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::{AgentIdentity, AgentSessionBinding};
use russh::keys::HashAlg;

/// A connection to the agent that signs.
pub type Client = AgentClient<Box<dyn AgentStream + Send + Unpin + 'static>>;

/// The pipe the Windows OpenSSH agent service (and 1Password on Windows) listens on.
pub const OPENSSH_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// How long the agent may take to list its keys. Some ask the user first (1Password's
/// approval, KeePassXC with a locked database), so this is generous.
// Shortened for this crate's unit tests.
const LIST_TIMEOUT: std::time::Duration =
    if cfg!(test) { std::time::Duration::from_millis(300) } else { std::time::Duration::from_secs(60) };

/// Where Komando reaches the SSH Agent, as Settings → Security & privacy's "SSH agent" names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Agent {
    /// A Unix socket at this path, or on Windows a named pipe.
    At(String),
    /// Windows without a setting: the OpenSSH agent's pipe, then Pageant.
    Windows,
    /// Pageant (Windows only).
    Pageant,
}

impl Agent {
    /// The agent the setting names. Empty finds the usual one: `SSH_AUTH_SOCK`, and on Windows
    /// without it, the OpenSSH agent's pipe and then Pageant. `none` switches the agent off, as
    /// `IdentityAgent none` does for `ssh`; `pageant` picks Pageant; anything else is a path,
    /// where `~` is the home folder.
    pub fn from_setting(setting: &str) -> Option<Agent> {
        let setting = setting.trim();
        if setting.eq_ignore_ascii_case("none") {
            return None;
        }
        if setting.eq_ignore_ascii_case("pageant") {
            return Some(Agent::Pageant);
        }
        if !setting.is_empty() {
            return Some(Agent::At(expand_home(setting, dirs::home_dir().as_deref())));
        }
        match std::env::var("SSH_AUTH_SOCK").ok().filter(|sock| !sock.trim().is_empty()) {
            Some(sock) => Some(Agent::At(sock)),
            None if cfg!(windows) => Some(Agent::Windows),
            None => None,
        }
    }

    /// How the connection log names it.
    pub fn label(&self) -> String {
        match self {
            Agent::At(path) => path.clone(),
            Agent::Windows => "the OpenSSH agent or Pageant".into(),
            Agent::Pageant => "Pageant".into(),
        }
    }

    /// The agent's keys, bound to the connection if `binding` is given, and the connection to
    /// sign with. `Ok(None)`: no agent is running where Komando looks by default on Windows,
    /// which is not worth a word. An agent named by a path that can't be reached is an error.
    pub async fn open(&self, binding: Option<&AgentSessionBinding>) -> Result<Option<Opened>> {
        if *self != Agent::Windows {
            return self.open_one(binding).await.map(Some);
        }
        // The OpenSSH agent service often runs empty beside Pageant: take the first that has
        // keys.
        match Agent::At(OPENSSH_PIPE.into()).open_one(binding).await {
            Ok(opened) if !opened.keys.is_empty() => return Ok(Some(opened)),
            Ok(_) => {}
            Err(err) => log::debug!("OpenSSH agent: {err:#}"),
        }
        match Agent::Pageant.open_one(binding).await {
            Ok(opened) => Ok(Some(opened)),
            Err(err) => {
                log::debug!("Pageant: {err:#}");
                Ok(None)
            }
        }
    }

    /// [`Self::open`] for one agent (not [`Agent::Windows`]). Reaching it and binding count
    /// towards the time limit too: an agent that hangs may take the connection and never answer,
    /// or leave its pipe busy.
    async fn open_one(&self, binding: Option<&AgentSessionBinding>) -> Result<Opened> {
        tokio::time::timeout(LIST_TIMEOUT, self.list_keys(binding))
            .await
            .map_err(|_| anyhow!("{} did not list its keys in time", self.label()))?
    }

    async fn list_keys(&self, binding: Option<&AgentSessionBinding>) -> Result<Opened> {
        let mut client = self.client().await?;
        if let Some(binding) = binding
            && let Err(err) = client.bind_session(binding, false).await
        {
            // Agents without OpenSSH's extension still sign; only keys limited to certain
            // servers need it.
            log::debug!("{}: no session binding: {err}", self.label());
        }
        let keys = client
            .request_identities()
            .await
            .map_err(|err| anyhow!("{} did not list its keys: {err}", self.label()))?;
        Ok(Opened { client, keys, agent: self.clone() })
    }

    /// The agent's keys, for picking one in the host form, once each: a key and its
    /// certificate are the same key there. Empty when no agent is running.
    pub async fn keys(&self) -> Result<Vec<Key>> {
        let mut keys: Vec<Key> = vec![];
        for key in self.open(None).await?.map(|opened| opened.keys).unwrap_or_default().iter().map(Key::of) {
            if !keys.iter().any(|k| k.fingerprint == key.fingerprint) {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    /// A connection to the agent. [`Agent::Windows`] takes the OpenSSH agent's pipe if it is
    /// there, else Pageant.
    async fn client(&self) -> Result<Client> {
        match self {
            #[cfg(windows)]
            Agent::Windows => match Agent::At(OPENSSH_PIPE.into()).connect().await {
                Ok(client) => Ok(client),
                Err(_) => Agent::Pageant.connect().await,
            },
            _ => self.connect().await,
        }
    }

    async fn connect(&self) -> Result<Client> {
        match self {
            #[cfg(unix)]
            Agent::At(path) => Ok(AgentClient::connect_uds(path)
                .await
                .map_err(|err| anyhow!("Couldn't reach the SSH agent at {path}: {err}"))?
                .dynamic()),
            #[cfg(windows)]
            Agent::At(path) => Ok(AgentClient::connect_named_pipe(path)
                .await
                .map_err(|err| anyhow!("Couldn't reach the SSH agent at {path}: {err}"))?
                .dynamic()),
            #[cfg(windows)]
            Agent::Pageant => {
                Ok(AgentClient::connect_pageant().await.map_err(|err| anyhow!("Couldn't reach Pageant: {err}"))?.dynamic())
            }
            // Not reached: only `client` calls this, and it picks the agent for `Agent::Windows`
            // itself. Kept so the match stays whole.
            #[cfg(windows)]
            Agent::Windows => Err(anyhow!("No agent chosen.")),
            #[cfg(not(windows))]
            Agent::Pageant | Agent::Windows => Err(anyhow!("Pageant runs on Windows only.")),
        }
    }

    /// Carry a forwarded agent channel from the server to this agent until either end closes.
    /// OpenSSH's agent is told which server the requests come through, as OpenSSH's client does, so
    /// keys limited to certain servers keep their limits.
    pub(crate) async fn relay(&self, channel: russh::Channel<russh::client::Msg>, binding: Option<AgentSessionBinding>) {
        // On Windows, the agent that has keys, as for signing in.
        let agent = match self {
            Agent::Windows => match self.open(None).await {
                Ok(Some(opened)) => opened.agent,
                _ => return,
            },
            _ => self.clone(),
        };
        let mut client = match agent.client().await {
            Ok(client) => client,
            Err(err) => {
                log::warn!("agent forwarding: {err:#}");
                return;
            }
        };
        if let Some(binding) = &binding
            && let Err(err) = client.bind_session(binding, true).await
        {
            log::warn!("{}: session-bind@openssh.com failed for agent forwarding (continuing without session binding): {err}", agent.label());
        }
        let agent = client.into_inner();
        if let Err(err) = relay_requests(channel.into_stream(), agent).await {
            log::debug!("agent forwarding ended: {err}");
        }
    }
}

/// The agent requests a forwarded channel may make: list the keys, sign with one, and the
/// `session-bind@openssh.com` and `query` extensions, which tell the agent where a request
/// comes through. Adding, removing and locking keys stay with this computer: a server would
/// otherwise be able to empty or lock the agent that every other SSH program here uses too.
const REQUEST_IDENTITIES: u8 = 11;
const SIGN_REQUEST: u8 = 13;
const EXTENSION: u8 = 27;
const FORWARDED_EXTENSIONS: [&[u8]; 2] = [b"session-bind@openssh.com", b"query"];
/// What the agent answers to a request it refuses.
const FAILURE: [u8; 5] = [0, 0, 0, 1, 5];
/// The longest message either side may send, as OpenSSH's agent takes it.
const MESSAGE_LIMIT: usize = 256 * 1024;

fn forwarded(request: &[u8]) -> bool {
    match request.first() {
        Some(&(REQUEST_IDENTITIES | SIGN_REQUEST)) => true,
        Some(&EXTENSION) => {
            let name = request.get(1..5).map(|len| u32::from_be_bytes(len.try_into().unwrap()) as usize);
            name.and_then(|len| request.get(5..5 + len)).is_some_and(|name| FORWARDED_EXTENSIONS.contains(&name))
        }
        _ => false,
    }
}

/// One length-prefixed agent message, without its length; `None` at a clean end.
async fn read_message(from: &mut (impl tokio::io::AsyncRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    use tokio::io::AsyncReadExt as _;
    let mut len = [0u8; 4];
    match from.read_exact(&mut len).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MESSAGE_LIMIT {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "agent message too long"));
    }
    let mut message = vec![0u8; len];
    from.read_exact(&mut message).await?;
    Ok(Some(message))
}

/// Carry requests from a forwarded channel to the agent one at a time, and each answer back,
/// answering the ones [`forwarded`] doesn't allow with a failure itself.
async fn relay_requests(
    mut channel: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    mut agent: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    while let Some(request) = read_message(&mut channel).await? {
        if !forwarded(&request) {
            log::debug!("agent forwarding: refused request type {:?}", request.first());
            channel.write_all(&FAILURE).await?;
            continue;
        }
        agent.write_all(&(request.len() as u32).to_be_bytes()).await?;
        agent.write_all(&request).await?;
        let Some(answer) = read_message(&mut agent).await? else { break };
        channel.write_all(&(answer.len() as u32).to_be_bytes()).await?;
        channel.write_all(&answer).await?;
    }
    channel.shutdown().await
}

/// An agent that answered, with the keys it offers.
pub struct Opened {
    pub client: Client,
    pub keys: Vec<AgentIdentity>,
    /// The agent that answered: on Windows, which of the two.
    pub agent: Agent,
}

/// One of the agent's keys, as the host form lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// `SHA256:…`, which a Host saves to sign in with only this key.
    pub fingerprint: String,
    /// "ssh-ed25519", "ecdsa-sha2-nistp256", …; a certificate's key type.
    pub algorithm: String,
    /// What the agent calls it: often a file name or an e-mail address, sometimes empty.
    pub comment: String,
    pub certificate: bool,
}

impl Key {
    pub fn of(identity: &AgentIdentity) -> Self {
        let (comment, certificate) = match identity {
            AgentIdentity::PublicKey { comment, .. } => (comment.clone(), false),
            AgentIdentity::Certificate { comment, .. } => (comment.clone(), true),
        };
        let key = identity.public_key();
        Key { fingerprint: fingerprint(identity), algorithm: key.algorithm().to_string(), comment, certificate }
    }

    /// Its comment, or its fingerprint when it has none.
    pub fn label(&self) -> &str {
        if self.comment.trim().is_empty() { &self.fingerprint } else { &self.comment }
    }
}

/// The SHA-256 fingerprint of an agent key: what a Host saves to sign in with only that key.
/// A certificate counts as the key it certifies.
pub fn fingerprint(identity: &AgentIdentity) -> String {
    identity.public_key().fingerprint(HashAlg::Sha256).to_string()
}

/// `path` with a leading `~` as the home folder.
fn expand_home(path: &str, home: Option<&std::path::Path>) -> String {
    match (path.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') => {
            format!("{}{rest}", home.display())
        }
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_names_the_agent() {
        assert_eq!(Agent::from_setting("none"), None);
        assert_eq!(Agent::from_setting(" NONE "), None);
        assert_eq!(Agent::from_setting("Pageant"), Some(Agent::Pageant));
        assert_eq!(Agent::from_setting("/run/agent.sock"), Some(Agent::At("/run/agent.sock".into())));
    }

    /// A server may list keys and sign; adding, removing and locking are answered with a
    /// failure without reaching the agent.
    #[test]
    fn a_forwarded_channel_can_only_list_and_sign() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let frame = |body: &[u8]| [&(body.len() as u32).to_be_bytes()[..], body].concat();
        let extension = |name: &[u8]| [&[EXTENSION][..], &(name.len() as u32).to_be_bytes(), name].concat();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (mut server, channel) = tokio::io::duplex(4096);
            let (agent, mut local) = tokio::io::duplex(4096);
            let relay = tokio::spawn(relay_requests(channel, agent));
            // The agent answers each request it gets with "success" and records it.
            let seen = tokio::spawn(async move {
                let mut seen = vec![];
                while let Ok(Some(request)) = read_message(&mut local).await {
                    seen.push(request[0]);
                    local.write_all(&[0, 0, 0, 1, 6]).await.unwrap();
                }
                seen
            });
            let requests: [(Vec<u8>, u8); 7] = [
                (vec![REQUEST_IDENTITIES], 6),
                (vec![19], 5),                    // remove all identities
                (vec![22, 0, 0, 0, 1, b'x'], 5),  // lock
                (vec![17, 0, 0, 0, 0], 5),        // add identity
                (extension(b"session-bind@openssh.com"), 6),
                (extension(b"other@example.com"), 5),
                (vec![SIGN_REQUEST, 0, 0, 0, 0], 6),
            ];
            for (request, expected) in &requests {
                server.write_all(&frame(request)).await.unwrap();
                let mut answer = [0u8; 5];
                server.read_exact(&mut answer).await.unwrap();
                assert_eq!(answer[4], *expected, "request {request:?}");
            }
            drop(server);
            relay.await.unwrap().ok();
            assert_eq!(seen.await.unwrap(), [REQUEST_IDENTITIES, EXTENSION, SIGN_REQUEST], "only these reached the agent");
        });
    }

    /// Regression: only listing the keys had a time limit, so signing in hung on an agent whose
    /// pipe stays busy or that takes the connection and never answers.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_agent_that_hangs_is_given_up() {
        use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
        let name = format!(r"\\.\pipe\komando-test-agent-{}", uuid::Uuid::new_v4());
        let _server = ServerOptions::new().first_pipe_instance(true).max_instances(1).create(&name).unwrap();
        let _other = ClientOptions::new().open(&name).unwrap();
        let opened = tokio::time::timeout(std::time::Duration::from_secs(5), Agent::At(name).open(None)).await;
        let Err(err) = opened.expect("given up") else { panic!("nothing answered") };
        assert!(err.to_string().contains("did not list its keys in time"), "{err:#}");
    }

    #[test]
    fn a_path_may_start_at_home() {
        let home = std::path::Path::new("/home/ada");
        assert_eq!(expand_home("~/.1password/agent.sock", Some(home)), "/home/ada/.1password/agent.sock");
        assert_eq!(expand_home("~", Some(home)), "/home/ada");
        assert_eq!(expand_home("~bob/agent.sock", Some(home)), "~bob/agent.sock");
        assert_eq!(expand_home("/tmp/agent.sock", Some(home)), "/tmp/agent.sock");
    }
}
