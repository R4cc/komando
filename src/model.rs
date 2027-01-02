//! Projects, Hosts and settings, persisted as TOML under the Komando data directory.
//!
//! Secrets never live here: a Host or Project only names a Credential by id, and the
//! Credential itself lives in the Vault (see `vault.rs`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

pub type ProjectId = String;
pub type HostId = String;
pub type CredentialId = String;

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// Where Komando keeps its files. `%APPDATA%\Komando` on Windows; `KOMANDO_HOME` overrides it.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("KOMANDO_HOME") {
        return PathBuf::from(dir);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Komando")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    /// Preset name (e.g. "red") or `#rrggbb`.
    pub color: String,
    /// Lucide icon name, or "letter" for the first letter of the name.
    #[serde(default = "default_project_icon")]
    pub icon: String,
    /// User name Hosts inherit when they set none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_user: Option<String>,
    /// The Project Credential: used by Hosts that set no Credential of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<CredentialId>,
    /// Jump Hosts its Hosts go through first, in order, unless a Host switches them off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jump_hosts: Vec<JumpHost>,
    /// Before typed-in Jump Hosts: the saved Host its Hosts were reached through. Read from
    /// older files and converted by `Library::load`; never written.
    #[serde(default, rename = "jump_host", skip_serializing)]
    legacy_jump_host: Option<HostId>,
    /// Startup Commands typed into every Host's shell, before the Host's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub startup_commands: Vec<StartupCommand>,
    /// Port Forwards every Host's SSH Session opens, before the Host's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_forwards: Vec<PortForward>,
    /// Agent Forwarding for its Hosts, unless a Host sets its own. Off unless switched on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub forward_agent: bool,
    /// Hosts in this Project, in sidebar order. A Host may appear in several Projects.
    #[serde(default)]
    pub hosts: Vec<HostId>,
    /// Local Shells that belong to this Project (shown in its group, in its color).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shells: Vec<LocalShell>,
    /// Highlight Rules color the output of its Hosts and Local Shells. Off overrides the Hosts.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub highlight: bool,
}

fn default_project_icon() -> String {
    "folder".into()
}

impl Project {
    /// An empty Project with a fresh id and no defaults for its Hosts.
    pub fn new(name: impl Into<String>, color: impl Into<String>, icon: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            color: color.into(),
            icon: icon.into(),
            default_user: None,
            credential: None,
            jump_hosts: vec![],
            legacy_jump_host: None,
            startup_commands: vec![],
            port_forwards: vec![],
            forward_agent: false,
            hosts: vec![],
            shells: vec![],
            highlight: true,
        }
    }

    /// The Credentials this Project refers to, in sidebar order: its default, then its Jump
    /// Hosts'. With [`Host::credential_refs`], every reference to a Credential there is
    /// (`Library::forget_credential` clears the same fields).
    fn credential_refs(&self) -> impl Iterator<Item = (&CredentialId, CredentialRef<'_>)> {
        let own = self.credential.as_ref().map(|c| (c, CredentialRef::Project(&self.name)));
        own.into_iter().chain(jump_credential_refs(&self.jump_hosts, &self.name))
    }
}

/// Where a Credential reference sits, named as the Vault page shows it.
enum CredentialRef<'a> {
    /// A Project's default Credential; the Project's name.
    Project(&'a str),
    /// A Host's own SSH Credential; the Host's name.
    Host(&'a str),
    /// A Host's FTP server or Remote Desktop: the Host's name and the protocol ("FTP", "RDP",
    /// "VNC").
    Desktop(&'a str, &'static str),
    /// A Jump Host, and the name of the Host or Project it belongs to.
    Jump(&'a JumpHost, &'a str),
}

/// The Credentials of a Host's or Project's Jump Hosts, in order.
fn jump_credential_refs<'a>(jumps: &'a [JumpHost], owner: &'a str) -> impl Iterator<Item = (&'a CredentialId, CredentialRef<'a>)> {
    jumps.iter().filter_map(move |j| Some((j.credential.as_ref()?, CredentialRef::Jump(j, owner))))
}

/// A Host setting that can come from the Project the Host is opened from.
///
/// In `library.toml` an inherited setting is left out, the Host's own value is written as is,
/// and a switched-off setting is written as `false`. Files from before this type existed only
/// have plain values and missing keys, so they read the same as they always did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Inherited<T> {
    /// Use the Project's value, if it has one.
    #[default]
    Project,
    /// The Host's own value.
    Own(T),
    /// Neither: no Jump Host (connect directly), no saved Credential or user (ask).
    Off,
}

impl<T> Inherited<T> {
    pub fn is_project(&self) -> bool {
        matches!(self, Inherited::Project)
    }

    pub fn own(&self) -> Option<&T> {
        match self {
            Inherited::Own(value) => Some(value),
            _ => None,
        }
    }

    /// The value in effect, given what the Project offers.
    pub fn or_project<'a>(&'a self, project: Option<&'a T>) -> Option<&'a T> {
        match self {
            Inherited::Project => project,
            Inherited::Own(value) => Some(value),
            Inherited::Off => None,
        }
    }
}

impl<T: Serialize> Serialize for Inherited<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            // Left out by `skip_serializing_if`; written as "no value" if it ever is not.
            Inherited::Project => serializer.serialize_none(),
            Inherited::Own(value) => value.serialize(serializer),
            Inherited::Off => serializer.serialize_bool(false),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Inherited<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr<T> {
            Switch(bool),
            Value(T),
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Switch(false) => Inherited::Off,
            Repr::Switch(true) => Inherited::Project,
            Repr::Value(value) => Inherited::Own(value),
        })
    }
}

/// Which of the SSH Agent's keys a Host signs in with (see `session::agent`).
///
/// In `library.toml` the default is left out, a single key is written as its fingerprint
/// (`agent = "SHA256:…"`), and no agent as `agent = false`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AgentUse {
    /// Every key the agent offers, until the server takes one.
    #[default]
    Any,
    /// Only the key with this SHA-256 fingerprint (`SHA256:…`): a server that counts each key
    /// offered as a failed try (OpenSSH's `MaxAuthTries`) refuses after a few.
    Key(String),
    /// Not the agent at all.
    Off,
}

impl AgentUse {
    pub fn is_any(&self) -> bool {
        *self == AgentUse::Any
    }
}

impl Serialize for AgentUse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            AgentUse::Any => serializer.serialize_bool(true),
            AgentUse::Key(fingerprint) => serializer.serialize_str(fingerprint),
            AgentUse::Off => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for AgentUse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Switch(bool),
            Key(String),
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Switch(true) => AgentUse::Any,
            Repr::Switch(false) => AgentUse::Off,
            Repr::Key(key) if key.trim().is_empty() => AgentUse::Any,
            Repr::Key(key) => AgentUse::Key(key.trim().to_string()),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Host {
    pub id: HostId,
    pub name: String,
    pub address: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Inherited::is_project")]
    pub user: Inherited<String>,
    #[serde(default, skip_serializing_if = "Inherited::is_project")]
    pub credential: Inherited<CredentialId>,
    /// Which of the SSH Agent's keys it signs in with, if any.
    #[serde(default, skip_serializing_if = "AgentUse::is_any")]
    pub agent: AgentUse,
    /// Agent Forwarding on or off for this Host; `None` takes the Project's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward_agent: Option<bool>,
    /// Go through the Project's Jump Hosts first, before the Host's own.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub use_project_jump_hosts: bool,
    /// The Host's own Jump Hosts, in the order they are signed in to, after the Project's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jump_hosts: Vec<JumpHost>,
    /// Before typed-in Jump Hosts: the saved Host this one was reached through. Read from
    /// older files and converted by `Library::load`; never written.
    #[serde(default, rename = "jump_host", skip_serializing)]
    legacy_jump_host: Inherited<HostId>,
    /// Startup Commands typed after the Project's (see `run_project_commands`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub startup_commands: Vec<StartupCommand>,
    /// Type the Project's Startup Commands before the Host's own.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub run_project_commands: bool,
    /// The Host's own Port Forwards, opened after the Project's (see `use_project_forwards`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_forwards: Vec<PortForward>,
    /// Open the Project's Port Forwards too.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub use_project_forwards: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The Host's Remote Desktop over RDP, if it offers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp: Option<Desktop>,
    /// The Host's Remote Desktop over VNC, if it offers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc: Option<Desktop>,
    /// Whether RDP is offered in the Host's menu, even before it is configured.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub rdp_enabled: bool,
    /// Whether VNC is offered in the Host's menu, even before it is configured.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub vnc_enabled: bool,
    /// Whether it offers a terminal over SSH. Off for a machine reached only by SFTP or a
    /// Remote Desktop.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub terminal: bool,
    /// Whether it offers its files over SFTP, in a Session of their own.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub files: bool,
    /// Whether it offers a terminal over Telnet (ADR 0022): for devices without SSH.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub telnet: bool,
    /// The port its Telnet server listens on, kept while Telnet is switched off.
    #[serde(default = "default_telnet_port", skip_serializing_if = "is_default_telnet_port")]
    pub telnet_port: u16,
    /// Whether it offers its files over FTP (ADR 0023): for NAS boxes, web hosting and devices
    /// without SSH.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ftp: bool,
    /// How its FTP server is reached and signed in to, kept while FTP is switched off.
    #[serde(default, skip_serializing_if = "FtpServer::is_default")]
    pub ftp_server: FtpServer,
    /// Its default Session: what clicking the Host in the sidebar opens when it has no
    /// Session yet (see `opens_with`).
    #[serde(default, skip_serializing_if = "Protocol::is_ssh")]
    pub opens: Protocol,
    /// Highlight Rules color its terminal output, when its Project's are on too.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub highlight: bool,
    /// Programs on it may copy to the clipboard (OSC 52): always (`Some(true)`), never, or
    /// as Settings say (`None`, see [`Settings::remote_clipboard`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<bool>,
}

/// Whether programs on a Host may copy to the clipboard (OSC 52) when the Host has no choice
/// of its own. Local shells always may: their programs can reach the clipboard anyway.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RemoteClipboard {
    /// The first copy asks: once, always for this Host, or never for it.
    #[default]
    Ask,
    Allow,
    Never,
}

/// How Komando reaches a Host, which is also the kind of Session it opens: a terminal over
/// SSH or Telnet, files over SFTP or FTP, or a Remote Desktop over RDP or VNC.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Ssh,
    Sftp,
    Telnet,
    Ftp,
    Rdp,
    Vnc,
}

impl Protocol {
    /// Every kind of Session a Host can offer, in the order its tabs show them.
    pub const ALL: [Protocol; 6] = [Protocol::Ssh, Protocol::Sftp, Protocol::Telnet, Protocol::Ftp, Protocol::Rdp, Protocol::Vnc];

    pub fn is_ssh(&self) -> bool {
        *self == Protocol::Ssh
    }

    /// RDP or VNC.
    pub fn is_desktop(self) -> bool {
        matches!(self, Protocol::Rdp | Protocol::Vnc)
    }

    /// "SSH", "SFTP", "Telnet", "FTP", "RDP", "VNC": how the UI names the protocol.
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Ssh => "SSH",
            Protocol::Sftp => "SFTP",
            Protocol::Telnet => "Telnet",
            Protocol::Ftp => "FTP",
            Protocol::Rdp => "RDP",
            Protocol::Vnc => "VNC",
        }
    }

    /// "Terminal", "Files", "Telnet", "FTP", "RDP", "VNC": how a tab names a Session of this
    /// kind.
    pub fn session_label(self) -> &'static str {
        match self {
            Protocol::Ssh => "Terminal",
            Protocol::Sftp => "Files",
            Protocol::Telnet => "Telnet",
            Protocol::Ftp => "FTP",
            Protocol::Rdp => "RDP",
            Protocol::Vnc => "VNC",
        }
    }

    /// The icon of a Session of this kind.
    pub fn icon(self) -> &'static str {
        match self {
            Protocol::Ssh => "terminal",
            Protocol::Sftp => "folder",
            Protocol::Telnet => "ethernet-port",
            Protocol::Ftp => "folder-sync",
            Protocol::Rdp | Protocol::Vnc => "monitor",
        }
    }

    /// The port a server of this kind listens on unless told otherwise.
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Ssh | Protocol::Sftp => 22,
            Protocol::Telnet => 23,
            Protocol::Ftp => 21,
            Protocol::Rdp => 3389,
            Protocol::Vnc => 5900,
        }
    }
}

/// A Remote Desktop a Host offers: an RDP or VNC server on the Host's own address.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Desktop {
    pub port: u16,
    /// RDP: the account to sign in with. None: the Host's user, or asked when connecting.
    /// VNC servers have no user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// RDP: the account's Windows domain. None: a local account (or one typed as
    /// `DOMAIN\user`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Its password in the Vault. None: asked when connecting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<CredentialId>,
    /// Reach it through the Host's SSH Session: a tunnel to the port on the Host itself
    /// (`localhost` as the SSH server sees it), so a VNC server need not listen on the network
    /// and nothing crosses it unencrypted. Off: connect straight to the Host's address.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub through_ssh: bool,
    /// How the desktop is shown and what input reaches it, set from its toolbar.
    #[serde(default, skip_serializing_if = "ViewerOptions::is_default")]
    pub viewer: ViewerOptions,
}

impl Desktop {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            port: protocol.default_port(),
            user: None,
            domain: None,
            credential: None,
            through_ssh: false,
            viewer: ViewerOptions::for_new_desktop(),
        }
    }
}

/// A Remote Desktop's viewing options: chosen in its toolbar, kept for the Host.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ViewerOptions {
    pub scaling: Scaling,
    pub quality: Quality,
    /// Show the desktop without sending it keyboard or mouse input.
    pub view_only: bool,
    /// Send the Windows key and system shortcuts (Alt+Tab, Ctrl+Esc, Print Screen) to the
    /// desktop while it has the keyboard, instead of to this PC.
    pub send_shortcuts: bool,
    /// Send media keys (play/pause, next, previous, stop) to the desktop.
    pub send_media_keys: bool,
    /// Send volume up, down and mute to the desktop.
    pub send_volume_keys: bool,
    /// Text copied on this PC can be pasted on the desktop, and text copied there lands on
    /// this PC's clipboard.
    pub share_clipboard: bool,
    /// RDP: ask the server for a desktop the size of the pane, and again when it changes.
    /// `None` follows Settings → Remote desktop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_window: Option<bool>,
}

impl Default for ViewerOptions {
    fn default() -> Self {
        Self {
            scaling: Scaling::Fit,
            quality: Quality::High,
            view_only: false,
            send_shortcuts: true,
            send_media_keys: true,
            send_volume_keys: false,
            share_clipboard: true,
            match_window: None,
        }
    }
}

impl ViewerOptions {
    /// A desktop added now: its quality is picked for the connection. The defaults stay what
    /// desktops saved without options had, so those keep their quality (High).
    pub fn for_new_desktop() -> Self {
        Self { quality: Quality::Auto, ..Self::default() }
    }

    pub fn shares_clipboard(self) -> bool {
        self.share_clipboard && !self.view_only
    }
}

impl ViewerOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// How a Remote Desktop's picture fills its pane.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Scaling {
    /// As large as fits, keeping its shape.
    #[default]
    Fit,
    /// One remote pixel per screen pixel; the view pans with the pointer when it is larger.
    Actual,
    /// The whole pane, its shape changed to fill it.
    Stretch,
}

impl Scaling {
    pub fn label(self) -> &'static str {
        match self {
            Scaling::Fit => "Fit",
            Scaling::Actual => "100%",
            Scaling::Stretch => "Stretch",
        }
    }
}

/// How much picture detail a Remote Desktop trades for speed. Applied when it connects.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// High, Medium or Low, picked when connecting from how long the desktop took to answer
    /// (docs/adr/0029-remote-desktop-quality-picked-from-the-link.md). New desktops start with
    /// it; those saved before it existed keep what they had.
    Auto,
    /// What desktops saved without a quality had, before Auto.
    #[default]
    High,
    Medium,
    Low,
}

/// Auto picks High for a desktop answering within this: a LAN, or a link that feels like one
/// (as SSH compression and Predictive Echo decide, ADR 0024 and 0026).
const HIGH_WITHIN: std::time::Duration = std::time::Duration::from_millis(30);
/// Auto picks Medium up to this, Low beyond: across an ocean, over satellite or a congested
/// mobile link.
const MEDIUM_WITHIN: std::time::Duration = std::time::Duration::from_millis(150);

impl Quality {
    pub const ALL: [Quality; 4] = [Quality::Auto, Quality::High, Quality::Medium, Quality::Low];

    /// The quality to connect with: for Auto, the pick for a desktop that took `setup` to
    /// answer when the connection opened (about a round trip); any other as it is.
    pub fn on_link(self, setup: std::time::Duration) -> Quality {
        match self {
            Quality::Auto if setup < HIGH_WITHIN => Quality::High,
            Quality::Auto if setup < MEDIUM_WITHIN => Quality::Medium,
            Quality::Auto => Quality::Low,
            quality => quality,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Quality::Auto => "Auto",
            Quality::High => "High",
            Quality::Medium => "Medium",
            Quality::Low => "Low",
        }
    }

    /// What it means for `protocol`, in a few words.
    pub fn describe(self, protocol: Protocol) -> &'static str {
        match (self, protocol) {
            (Quality::Auto, _) => "Picked for the connection",
            (Quality::High, Protocol::Rdp) => "All visual effects",
            (Quality::Medium, Protocol::Rdp) => "No wallpaper or animations",
            (Quality::Low, Protocol::Rdp) => "Plain windows, fastest",
            (Quality::High, _) => "Full color",
            (Quality::Medium, _) => "65,536 colors",
            (Quality::Low, _) => "256 colors, fastest",
        }
    }
}

impl Host {
    /// The part of the route inherited from the Project, before this Host's own Jump Hosts.
    pub(crate) fn project_jumps<'a>(&self, project: &'a Project) -> &'a [JumpHost] {
        if self.use_project_jump_hosts { &project.jump_hosts } else { &[] }
    }

    /// The Credentials this Host refers to, in sidebar order: its own SSH Credential (not an
    /// inherited one), its FTP server's, its Remote Desktops' (RDP, then VNC), then its Jump
    /// Hosts'.
    fn credential_refs(&self) -> impl Iterator<Item = (&CredentialId, CredentialRef<'_>)> {
        let own = self.credential.own().map(|c| (c, CredentialRef::Host(&self.name)));
        let ftp = self.ftp_server.credential.as_ref().map(|c| (c, CredentialRef::Desktop(&self.name, "FTP")));
        let desktops = [(&self.rdp, "RDP"), (&self.vnc, "VNC")]
            .into_iter()
            .filter_map(|(desktop, protocol)| Some((desktop.as_ref()?.credential.as_ref()?, CredentialRef::Desktop(&self.name, protocol))));
        own.into_iter().chain(ftp).chain(desktops).chain(jump_credential_refs(&self.jump_hosts, &self.name))
    }

    /// Whether a kind of Session is switched on. A Remote Desktop switched on still needs its
    /// settings before it is offered (see `offers`).
    pub fn session_enabled(&self, protocol: Protocol) -> bool {
        match protocol {
            Protocol::Ssh => self.terminal,
            Protocol::Sftp => self.files,
            Protocol::Telnet => self.telnet,
            Protocol::Ftp => self.ftp,
            Protocol::Rdp => self.rdp_enabled,
            Protocol::Vnc => self.vnc_enabled,
        }
    }

    /// Whether it offers a kind of Session: switched on, and for a Remote Desktop set up.
    /// These are the Host's tabs.
    pub fn offers(&self, protocol: Protocol) -> bool {
        self.session_enabled(protocol) && (!protocol.is_desktop() || self.desktop(protocol).is_some())
    }

    /// The kinds of Session it offers, in tab order.
    pub fn sessions(&self) -> Vec<Protocol> {
        Protocol::ALL.into_iter().filter(|p| self.offers(*p)).collect()
    }

    /// The Host's Remote Desktop over `protocol`, if it has one (never for SSH, SFTP, Telnet or
    /// FTP).
    pub fn desktop(&self, protocol: Protocol) -> Option<&Desktop> {
        match protocol {
            Protocol::Ssh | Protocol::Sftp | Protocol::Telnet | Protocol::Ftp => None,
            Protocol::Rdp => self.rdp.as_ref(),
            Protocol::Vnc => self.vnc.as_ref(),
        }
    }

    pub fn desktop_mut(&mut self, protocol: Protocol) -> Option<&mut Desktop> {
        match protocol {
            Protocol::Ssh | Protocol::Sftp | Protocol::Telnet | Protocol::Ftp => None,
            Protocol::Rdp => self.rdp.as_mut(),
            Protocol::Vnc => self.vnc.as_mut(),
        }
    }

    /// The Remote Desktops it offers, RDP first.
    pub fn desktops(&self) -> impl Iterator<Item = Protocol> + '_ {
        [Protocol::Rdp, Protocol::Vnc].into_iter().filter(|p| self.desktop(*p).is_some())
    }

    /// What a click opens: what `opens` says while the Host still offers it, else the first
    /// Session it offers, else its terminal.
    pub fn opens_with(&self) -> Protocol {
        if self.offers(self.opens) {
            self.opens
        } else {
            self.sessions().first().copied().unwrap_or(Protocol::Ssh)
        }
    }

    /// A Host with a fresh id that takes everything it can from its Project.
    pub fn new(name: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            address: address.into(),
            port: default_port(),
            user: Inherited::Project,
            credential: Inherited::Project,
            agent: AgentUse::Any,
            forward_agent: None,
            use_project_jump_hosts: true,
            jump_hosts: vec![],
            legacy_jump_host: Inherited::Project,
            startup_commands: vec![],
            run_project_commands: true,
            port_forwards: vec![],
            use_project_forwards: true,
            color: None,
            icon: None,
            rdp: None,
            vnc: None,
            rdp_enabled: true,
            vnc_enabled: true,
            terminal: true,
            files: true,
            telnet: false,
            telnet_port: default_telnet_port(),
            ftp: false,
            ftp_server: FtpServer::default(),
            opens: Protocol::Ssh,
            highlight: true,
            clipboard: None,
        }
    }
}

/// A Host's FTP server (ADR 0023): where it listens, who signs in, and whether over TLS.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FtpServer {
    #[serde(default = "default_ftp_port")]
    pub port: u16,
    /// The account to sign in with. None: asked when connecting. Not the Host's SSH user: an
    /// FTP server has accounts of its own more often than not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Its password in the Vault. None: asked when connecting (anonymous needs none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<CredentialId>,
    /// Encrypt with TLS (explicit FTPS), and refuse a server that doesn't offer it. Off: plain
    /// FTP, with the password and files readable on the way.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub tls: bool,
}

impl Default for FtpServer {
    fn default() -> Self {
        Self { port: default_ftp_port(), user: None, credential: None, tls: true }
    }
}

impl FtpServer {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_ftp_port() -> u16 {
    Protocol::Ftp.default_port()
}

fn default_telnet_port() -> u16 {
    Protocol::Telnet.default_port()
}

fn is_default_telnet_port(port: &u16) -> bool {
    *port == default_telnet_port()
}

/// A Jump Host: a machine signed in to on the way to a Host, typed in where it is used.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JumpHost {
    pub address: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// None: asked when connecting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Its password in the Vault (a key, for Jump Hosts converted from saved Hosts).
    /// None: asked when connecting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<CredentialId>,
}

impl JumpHost {
    pub fn new(address: impl Into<String>) -> Self {
        Self { address: address.into(), port: default_port(), user: None, credential: None }
    }

    /// `user@address:port`, leaving out what is not set or is the default.
    pub fn label(&self) -> String {
        let user = self.user.as_deref().map(|u| format!("{u}@")).unwrap_or_default();
        let port = if self.port == default_port() { String::new() } else { format!(":{}", self.port) };
        format!("{user}{}{port}", self.address)
    }
}

/// A Startup Command: a line typed into an SSH Session's shell, as if the user typed it.
///
/// Without `wait_for` it is typed once the shell is ready and has gone quiet. With it, it is
/// typed once that text appears in the output, after the previous command's line (or, for
/// the first, once signed in), such as a root prompt after `sudo -i`.
///
/// In `library.toml` one without `wait_for` is written as plain text, as all were before
/// waiting existed; one with it as `{ wait_for = "...", command = "..." }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupCommand {
    pub wait_for: Option<String>,
    pub command: String,
}

impl StartupCommand {
    pub fn new(command: impl Into<String>) -> Self {
        Self { wait_for: None, command: command.into() }
    }

    pub fn after(wait_for: impl Into<String>, command: impl Into<String>) -> Self {
        Self { wait_for: Some(wait_for.into()), command: command.into() }
    }

    /// The command, with what it waits for in front: `[# ] cd /srv`.
    pub fn label(&self) -> String {
        match &self.wait_for {
            Some(text) => format!("[{text}] {}", self.command),
            None => self.command.clone(),
        }
    }

    /// Whether it waits for a password question, so its command would be a password saved
    /// unencrypted (and shared with a Project). Komando never saves one: forms refuse it,
    /// imports and shared files leave it out.
    pub fn answers_password(&self) -> bool {
        // Any sudo prompt at all, or text naming a password in any language.
        self.wait_for.as_deref().is_some_and(|text| {
            text.to_lowercase().contains("[sudo") || crate::session::password_prompt::mentions_password(text)
        })
    }
}

impl From<&str> for StartupCommand {
    fn from(command: &str) -> Self {
        Self::new(command)
    }
}

impl PartialEq<&str> for StartupCommand {
    fn eq(&self, other: &&str) -> bool {
        self.wait_for.is_none() && self.command == *other
    }
}

impl Serialize for StartupCommand {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Step<'a> {
            wait_for: &'a str,
            command: &'a str,
        }
        match &self.wait_for {
            None => serializer.serialize_str(&self.command),
            Some(wait_for) => Step { wait_for, command: &self.command }.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for StartupCommand {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Line(String),
            Step {
                #[serde(default)]
                wait_for: Option<String>,
                command: String,
            },
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Line(command) => Self::new(command),
            Repr::Step { wait_for, command } => Self { wait_for: wait_for.filter(|w| !w.is_empty()), command },
        })
    }
}

/// What a Port Forward carries, and which way.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum ForwardKind {
    /// A port on this computer reaches an address from the Host's side (`ssh -L`).
    #[default]
    Local,
    /// A port on the Host reaches an address from this computer's side (`ssh -R`).
    Remote,
    /// A SOCKS5 proxy on this computer whose connections leave from the Host (`ssh -D`).
    Socks,
}

impl ForwardKind {
    pub const ALL: [ForwardKind; 3] = [ForwardKind::Local, ForwardKind::Remote, ForwardKind::Socks];

    pub fn label(self) -> &'static str {
        match self {
            ForwardKind::Local => "Local",
            ForwardKind::Remote => "Remote",
            ForwardKind::Socks => "SOCKS",
        }
    }

    /// Whether it sends its connections to an address of its own (SOCKS asks each program).
    pub fn has_target(self) -> bool {
        self != ForwardKind::Socks
    }

    /// Whether it listens on this computer, rather than on the Host.
    pub fn listens_here(self) -> bool {
        self != ForwardKind::Remote
    }
}

/// A Port Forward: connections to a port carried through a Host's SSH connection, for as long
/// as its SSH Session is connected.
///
/// It listens on loopback only (this computer, or the Host for a Remote forward), unless
/// `open_to_network` lets other machines on that network connect to it too.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortForward {
    #[serde(default)]
    pub kind: ForwardKind,
    /// The port it listens on: on this computer, or on the Host for a Remote forward.
    pub port: u16,
    /// Where its connections go: resolved on the Host for a Local forward, on this computer
    /// for a Remote one. Empty for SOCKS, whose programs say where.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to_host: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub to_port: u16,
    /// Listen on every network interface, not only loopback.
    #[serde(default, skip_serializing_if = "is_false")]
    pub open_to_network: bool,
}

impl PortForward {
    /// Whether both listen on the same port in the same place (this computer, or the Host),
    /// so they can't both open in one Session.
    pub fn same_listener(&self, other: &PortForward) -> bool {
        self.port == other.port && self.kind.listens_here() == other.kind.listens_here()
    }

    pub fn local(port: u16, to_host: impl Into<String>, to_port: u16) -> Self {
        Self { kind: ForwardKind::Local, port, to_host: to_host.into(), to_port, open_to_network: false }
    }

    pub fn remote(port: u16, to_host: impl Into<String>, to_port: u16) -> Self {
        Self { kind: ForwardKind::Remote, port, to_host: to_host.into(), to_port, open_to_network: false }
    }

    pub fn socks(port: u16) -> Self {
        Self { kind: ForwardKind::Socks, port, to_host: String::new(), to_port: 0, open_to_network: false }
    }

    /// Where it sends connections, `host:port` (IPv6 addresses in brackets).
    pub fn target(&self) -> String {
        if self.to_host.contains(':') {
            format!("[{}]:{}", self.to_host, self.to_port)
        } else {
            format!("{}:{}", self.to_host, self.to_port)
        }
    }

    /// What it does, short: "5432 → db.internal:5432", "Remote 8080 → localhost:3000",
    /// "SOCKS on 1080".
    pub fn label(&self) -> String {
        match self.kind {
            ForwardKind::Local => format!("{} → {}", self.port, self.target()),
            ForwardKind::Remote => format!("Remote {} → {}", self.port, self.target()),
            ForwardKind::Socks => format!("SOCKS on {}", self.port),
        }
    }
}

fn is_zero(value: &u16) -> bool {
    *value == 0
}

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

/// Where a Jump Host on a Host's way is saved: the n-th of a Project's or of a Host's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpOwner {
    Project(ProjectId, usize),
    Host(HostId, usize),
}

/// A Jump Host on a Host's way, with where it is saved, so what is typed for it while
/// connecting can be saved there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteJump {
    pub owner: JumpOwner,
    pub jump: JumpHost,
}

pub(crate) fn yes() -> bool {
    true
}

pub(crate) fn is_true(value: &bool) -> bool {
    *value
}

pub(crate) fn default_port() -> u16 {
    22
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LocalShell {
    pub name: String,
    pub program: String,
    /// None selects artwork from the program or WSL distribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Left out of the sidebar (standalone shells only); still found by search, and shown
    /// while it has Sessions open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

impl LocalShell {
    /// The arguments as one line, quoting those with spaces, for editing.
    pub fn args_line(&self) -> String {
        self.args
            .iter()
            .map(|a| if a.is_empty() || a.contains(char::is_whitespace) { format!("\"{a}\"") } else { a.clone() })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Split a line of arguments at spaces; double quotes keep spaces inside one argument.
pub fn split_args(line: &str) -> Vec<String> {
    let mut args = vec![];
    let mut current = String::new();
    let (mut quoted, mut started) = (false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// A Host's effective settings when opened from a specific Project.
///
/// The Host's own values win; anything it leaves to the Project comes from the Project it was
/// opened from. The same Host can therefore look and authenticate differently per Project.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedHost {
    pub host_id: HostId,
    pub project_id: ProjectId,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: Option<String>,
    pub credential: Option<CredentialId>,
    /// Where the credential came from, so "save password" can offer the right target.
    pub credential_source: CredentialSource,
    /// Which of the SSH Agent's keys it signs in with.
    pub agent: AgentUse,
    /// Agent Forwarding: the Host's own choice, else the Project's.
    pub forward_agent: bool,
    /// The Jump Hosts to sign in to first, in order: the Project's (unless the Host
    /// switches them off), then the Host's own. Empty: connect directly.
    pub jump_hosts: Vec<RouteJump>,
    /// The Project's Startup Commands (unless the Host skips them), then the Host's own.
    pub startup_commands: Vec<StartupCommand>,
    /// The Project's Port Forwards (unless the Host leaves them out), then the Host's own.
    pub port_forwards: Vec<PortForward>,
    pub color: String,
    pub icon: String,
}

impl ResolvedHost {
    /// Whether connecting reads the Vault: the Host or one of its Jump Hosts signs in with a
    /// saved Credential. Opening and reconnecting both unlock it first when it's locked.
    pub fn signs_in_with_vault(&self) -> bool {
        self.credential.is_some() || self.jump_hosts.iter().any(|j| j.jump.credential.is_some())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSource {
    Host,
    Project,
    /// Neither has one: asked on connect, and may be saved for the Host or the Project.
    None,
    /// The Host ignores the Project Credential: asked on connect, saved for the Host only.
    Off,
}

pub fn resolve(host: &Host, project: &Project) -> ResolvedHost {
    let (credential, credential_source) = match (&host.credential, &project.credential) {
        (Inherited::Own(c), _) => (Some(c.clone()), CredentialSource::Host),
        (Inherited::Off, _) => (None, CredentialSource::Off),
        (Inherited::Project, Some(c)) => (Some(c.clone()), CredentialSource::Project),
        (Inherited::Project, None) => (None, CredentialSource::None),
    };
    let project_jumps = host
        .project_jumps(project)
        .iter()
        .enumerate()
        .map(|(i, jump)| RouteJump { owner: JumpOwner::Project(project.id.clone(), i), jump: jump.clone() });
    let own_jumps =
        host.jump_hosts.iter().enumerate().map(|(i, jump)| RouteJump { owner: JumpOwner::Host(host.id.clone(), i), jump: jump.clone() });
    let mut startup_commands = if host.run_project_commands { project.startup_commands.clone() } else { vec![] };
    startup_commands.extend(host.startup_commands.iter().cloned());
    let mut port_forwards = if host.use_project_forwards { project.port_forwards.clone() } else { vec![] };
    port_forwards.extend(host.port_forwards.iter().cloned());
    ResolvedHost {
        host_id: host.id.clone(),
        project_id: project.id.clone(),
        name: host.name.clone(),
        address: host.address.clone(),
        port: host.port,
        user: host.user.or_project(project.default_user.as_ref()).cloned(),
        credential,
        credential_source,
        agent: host.agent.clone(),
        forward_agent: host.forward_agent.unwrap_or(project.forward_agent),
        jump_hosts: project_jumps.chain(own_jumps).collect(),
        startup_commands,
        port_forwards,
        color: host.color.clone().unwrap_or_else(|| project.color.clone()),
        icon: host.icon.clone().unwrap_or_else(|| "server".into()),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Library {
    /// Local Shells that belong to no Project; shown at the top of the sidebar.
    /// `None` (not set in the file) means the shells detected on this PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shells: Option<Vec<LocalShell>>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub hosts: Vec<Host>,
}

impl Library {
    pub const FILE: &'static str = "library.toml";

    /// The newest layout of the file this version reads and writes (see [`DataVersion`]).
    /// 2: a Host's Sessions (`terminal`, `files`, and `opens = "sftp"`), which an older
    /// Komando would misread as a Host that always has a terminal.
    /// 3: Telnet (`telnet`, `opens = "telnet"`) and FTP (`ftp`, `ftp_server`, `opens = "ftp"`),
    /// which an older Komando can't read.
    /// 4: a Remote Desktop's `quality = "auto"`, which an older Komando can't read.
    pub const VERSION: DataVersion = 4;

    /// The saved Hosts and Projects, or none on first run. A file that can't be read is kept
    /// aside (see [`Unreadable`]): saving over it would lose every Host. The newest backup
    /// takes its place, if there is one (see `backup.rs`).
    pub fn load(dir: &Path) -> (Self, Option<Unreadable>) {
        let (mut library, mut unreadable) = load_toml::<Self>(dir, Self::FILE, Self::VERSION, "your hosts", "Hosts and Projects");
        if let Some(lost) = unreadable.as_mut().filter(|u| !u.in_place.as_ref().is_some_and(|held| held.newer))
            && let Some((day, backup)) = crate::backup::newest(dir)
        {
            lost.message.push_str(&format!(" Komando went back to your hosts from {day}."));
            // Saved now, not with the next change: the next start would otherwise find no file.
            if lost.in_place.is_none()
                && let Err(err) = backup.save(dir)
            {
                log::error!("Saving the hosts from the backup: {err:#}");
            }
            library = Some(backup);
        }
        let mut library = library.unwrap_or_default();
        library.convert_legacy_jump_hosts();
        (library, unreadable)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        save_toml(dir, Self::FILE, Self::VERSION, self)
    }

    /// [`Library::save`], giving the [`file_revision`] of what it wrote.
    pub fn save_revision(&self, dir: &Path) -> Result<u64> {
        save_toml_revision(dir, Self::FILE, Self::VERSION, self)
    }

    /// Local Shells outside any Project, hidden ones included.
    pub fn standalone_shells(&self) -> Vec<LocalShell> {
        self.shells.clone().unwrap_or_else(default_shells)
    }

    /// Look up one standalone Local Shell by name without cloning the rest when saved.
    pub fn find_standalone_shell(&self, name: &str) -> Option<LocalShell> {
        match &self.shells {
            Some(shells) => shells.iter().find(|s| s.name == name).cloned(),
            None => default_shells().into_iter().find(|s| s.name == name),
        }
    }

    /// Whether a standalone Local Shell with `name` exists, without cloning `LocalShell`s when saved.
    pub fn has_standalone_shell(&self, name: &str) -> bool {
        match &self.shells {
            Some(shells) => shells.iter().any(|s| s.name == name),
            None => default_shells().iter().any(|s| s.name == name),
        }
    }

    /// The standalone shells to change: the detected ones become a saved list on first change.
    pub fn standalone_shells_mut(&mut self) -> &mut Vec<LocalShell> {
        self.shells.get_or_insert_with(default_shells)
    }

    /// Bring back the shells detected on this PC: shown again if hidden, added if removed.
    /// Shells added by hand stay.
    pub fn restore_detected_shells(&mut self) {
        crate::wsl::refresh();
        #[cfg(windows)]
        refresh_pwsh();
        let shells = self.standalone_shells_mut();
        for detected in default_shells() {
            match shells.iter_mut().find(|s| s.name == detected.name) {
                Some(existing) => existing.hidden = false,
                None => shells.push(detected),
            }
        }
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn host(&self, id: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }

    /// A Project's Hosts, in its order. More than a few are looked up through an index: `host`
    /// goes through the Library for each.
    pub fn hosts_of<'a>(&'a self, project: &'a Project) -> impl Iterator<Item = &'a Host> + 'a {
        let index = (project.hosts.len() > 32).then(|| self.host_indices());
        project.hosts.iter().filter_map(move |id| match &index {
            Some(index) => index.get(id.as_str()).map(|&i| &self.hosts[i]),
            None => self.host(id),
        })
    }

    /// Build once for a batch of Project lookups. Indices stay valid while the Library is
    /// unchanged; do not persist them across edits. Like `host`, the first duplicate wins.
    pub fn host_indices(&self) -> HashMap<&str, usize> {
        let mut index = HashMap::with_capacity(self.hosts.len());
        for (i, host) in self.hosts.iter().enumerate() {
            index.entry(host.id.as_str()).or_insert(i);
        }
        index
    }

    pub fn resolve(&self, project_id: &str, host_id: &str) -> Option<ResolvedHost> {
        Some(resolve(self.host(host_id)?, self.project(project_id)?))
    }

    /// A saved Jump Host, to change it.
    pub fn jump_host_mut(&mut self, owner: &JumpOwner) -> Option<&mut JumpHost> {
        match owner {
            JumpOwner::Project(id, i) => self.projects.iter_mut().find(|p| &p.id == id)?.jump_hosts.get_mut(*i),
            JumpOwner::Host(id, i) => self.hosts.iter_mut().find(|h| &h.id == id)?.jump_hosts.get_mut(*i),
        }
    }

    /// Turn Jump Hosts saved as Hosts (older files) into typed-in ones: each becomes the
    /// address, port, user and Credential it had, after the Jump Hosts it was reached through
    /// itself. The Hosts stay. A Host that set its own Jump Host, or connected directly,
    /// leaves the Project's Jump Hosts off, as does a Project's Jump Host in that Project.
    pub(crate) fn convert_legacy_jump_hosts(&mut self) {
        let legacy = self.projects.iter().any(|p| p.legacy_jump_host.is_some())
            || self.hosts.iter().any(|h| !h.legacy_jump_host.is_project());
        if !legacy {
            return;
        }
        let project_jumps: Vec<Vec<JumpHost>> = self
            .projects
            .iter()
            .map(|p| p.legacy_jump_host.as_deref().map(|jump| self.legacy_chain(&p.id, jump)).unwrap_or_default())
            .collect();
        let host_jumps: Vec<(bool, Vec<JumpHost>)> = self
            .hosts
            .iter()
            .map(|h| match &h.legacy_jump_host {
                Inherited::Own(jump) => {
                    let project = self.projects.iter().find(|p| p.hosts.contains(&h.id)).map(|p| p.id.as_str()).unwrap_or("");
                    (false, self.legacy_chain(project, jump))
                }
                Inherited::Off => (false, vec![]),
                Inherited::Project => {
                    let is_project_jump = self
                        .projects
                        .iter()
                        .any(|p| p.hosts.contains(&h.id) && p.legacy_jump_host.as_deref() == Some(h.id.as_str()));
                    (!is_project_jump, vec![])
                }
            })
            .collect();
        for (project, jumps) in self.projects.iter_mut().zip(project_jumps) {
            project.legacy_jump_host = None;
            if !jumps.is_empty() {
                project.jump_hosts = jumps;
            }
        }
        for (host, (use_project, jumps)) in self.hosts.iter_mut().zip(host_jumps) {
            host.legacy_jump_host = Inherited::Project;
            host.use_project_jump_hosts &= use_project;
            if !jumps.is_empty() {
                host.jump_hosts = jumps;
            }
        }
    }

    /// The legacy Jump Host `jump`, reached from a Host in Project `from`, as typed-in Jump
    /// Hosts: those it was reached through first, then itself. It took its settings from
    /// `from` if it was in it, otherwise from the first Project holding it. A missing Host
    /// or a cycle ends the chain.
    fn legacy_chain(&self, from: &str, jump: &str) -> Vec<JumpHost> {
        let mut chain = vec![];
        let mut seen: Vec<HostId> = vec![];
        let (mut from, mut next) = (from.to_string(), Some(jump.to_string()));
        while let Some(id) = next.take() {
            if seen.contains(&id) {
                break;
            }
            let project = match self.project(&from) {
                Some(p) if p.hosts.contains(&id) => Some(p),
                _ => self.projects.iter().find(|p| p.hosts.contains(&id)),
            };
            let (Some(host), Some(project)) = (self.host(&id), project) else { break };
            let credential = match (&host.credential, &project.credential) {
                (Inherited::Own(c), _) => Some(c.clone()),
                (Inherited::Project, c) => c.clone(),
                (Inherited::Off, _) => None,
            };
            chain.push(JumpHost {
                address: host.address.clone(),
                port: host.port,
                user: host.user.or_project(project.default_user.as_ref()).cloned(),
                credential,
            });
            // A Project's Jump Host connected directly itself.
            let project_jump = project.legacy_jump_host.as_ref().filter(|j| **j != id);
            next = host.legacy_jump_host.or_project(project_jump).cloned();
            from = project.id.clone();
            seen.push(id);
        }
        chain.reverse();
        chain
    }

    /// Copy a Host into the Project it was picked from, right below the original. The copy
    /// keeps every setting, including its Credential (shared, not copied in the Vault), and
    /// is named "<name> (copy)", numbered when that name is taken. Returns the copy's id.
    pub fn duplicate_host(&mut self, project_id: &str, host_id: &str) -> Option<HostId> {
        let original = self.host(host_id)?.clone();
        let project = self.projects.iter().position(|p| p.id == project_id)?;
        let taken = |name: &str| self.hosts.iter().any(|h| h.name == name);
        let mut name = format!("{} (copy)", original.name);
        let mut n = 2;
        while taken(&name) {
            name = format!("{} (copy {n})", original.name);
            n += 1;
        }
        let copy = Host { id: new_id(), name, ..original };
        let id = copy.id.clone();
        let hosts = &mut self.projects[project].hosts;
        let at = hosts.iter().position(|h| h == host_id).map_or(hosts.len(), |i| i + 1);
        hosts.insert(at, id.clone());
        let after = self.hosts.iter().position(|h| h.id == host_id).map_or(self.hosts.len(), |i| i + 1);
        self.hosts.insert(after, copy);
        Some(id)
    }

    /// Move a Host from one Project to the end of another. A Host that is already in the
    /// other Project only leaves this one. Its own settings stay; what it took from the
    /// Project (user, Credential, Jump Hosts, Startup Commands) now comes from the new one.
    /// Returns false when nothing changed, also when the move would give the Host two Port
    /// Forwards on one port (see `forward_clash`).
    pub fn move_host(&mut self, host_id: &str, from: &str, to: &str) -> bool {
        let position = |id: &str| self.projects.iter().position(|p| p.id == id);
        let (Some(from), Some(to)) = (position(from), position(to)) else { return false };
        if from == to || self.host(host_id).is_none() || !self.projects[from].hosts.iter().any(|h| h == host_id) {
            return false;
        }
        if self.forward_clash(host_id, &self.projects[to].id).is_some() {
            return false;
        }
        self.projects[from].hosts.retain(|h| h != host_id);
        if !self.projects[to].hosts.iter().any(|h| h == host_id) {
            self.projects[to].hosts.push(host_id.to_string());
        }
        true
    }

    /// The first of `project_id`'s Port Forwards that listens where one of `host_id`'s own does,
    /// with that one of the Host's, when the Host opens its Project's forwards: as part of that
    /// Project it couldn't open both. The host and project forms refuse the same.
    pub fn forward_clash(&self, host_id: &str, project_id: &str) -> Option<(&PortForward, &PortForward)> {
        let host = self.host(host_id).filter(|h| h.use_project_forwards)?;
        let project = self.project(project_id)?;
        project
            .port_forwards
            .iter()
            .find_map(|theirs| host.port_forwards.iter().find(|own| own.same_listener(theirs)).map(|own| (theirs, own)))
    }

    /// Move a Host to another place in its Project's sidebar order. `index` is where it goes
    /// among the Project's Hosts as they are now (0 is the top, the number of Hosts the
    /// bottom). Returns false when nothing changed.
    pub fn reorder_host(&mut self, project_id: &str, host_id: &str, index: usize) -> bool {
        let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) else { return false };
        let Some(from) = project.hosts.iter().position(|h| h == host_id) else { return false };
        move_to_slot(&mut project.hosts, from, index)
    }

    /// Move an entire Project to an insertion slot in the current sidebar order.
    pub fn reorder_project(&mut self, id: &str, index: usize) -> bool {
        let Some(from) = self.projects.iter().position(|p| p.id == id) else { return false };
        move_to_slot(&mut self.projects, from, index)
    }

    /// Delete a Host.
    pub fn remove_host(&mut self, id: &str) {
        self.hosts.retain(|h| h.id != id);
        for project in &mut self.projects {
            project.hosts.retain(|h| h != id);
        }
    }

    /// Delete a Project, and the Hosts that are in no other Project.
    pub fn remove_project(&mut self, id: &str) {
        let Some(index) = self.projects.iter().position(|p| p.id == id) else { return };
        let project = self.projects.remove(index);
        let elsewhere = host_ids(&self.projects);
        let gone: HashSet<&str> = project.hosts.iter().map(String::as_str).filter(|h| !elsewhere.contains(h)).collect();
        self.hosts.retain(|h| !gone.contains(h.id.as_str()));
    }

    /// How many of a Project's Hosts are in no other Project, and go when it is deleted.
    pub fn hosts_only_in(&self, project: &Project) -> usize {
        let elsewhere = host_ids(self.projects.iter().filter(|p| p.id != project.id));
        project.hosts.iter().filter(|h| !elsewhere.contains(h.as_str())).count()
    }

    /// Number of Hosts, Projects and Jump Hosts that reference a Credential, for "used by N"
    /// hints and to tell when one is no longer needed.
    pub fn credential_users(&self, credential: &str) -> usize {
        self.hosts
            .iter()
            .flat_map(Host::credential_refs)
            .chain(self.projects.iter().flat_map(Project::credential_refs))
            .filter(|(c, _)| *c == credential)
            .count()
    }

    /// What signs in with a Credential, for the Vault page: "web01", "web01 (RDP)",
    /// "bastion (jump host for web01)", "Production (project)". Each once, in library order.
    pub fn credential_uses(&self, credential: &str) -> Vec<String> {
        self.uses_where(|c| c == credential).remove(credential).unwrap_or_default()
    }

    /// [`Library::credential_uses`] of every Credential that has any, in one pass over the
    /// Library.
    pub fn all_credential_uses(&self) -> HashMap<&str, Vec<String>> {
        self.uses_where(|_| true)
    }

    fn uses_where(&self, wanted: impl Fn(&str) -> bool) -> HashMap<&str, Vec<String>> {
        let mut uses: HashMap<&str, Vec<String>> = HashMap::new();
        let mut seen = HashSet::new();
        let refs = self.projects.iter().flat_map(Project::credential_refs).chain(self.hosts.iter().flat_map(Host::credential_refs));
        for (credential, at) in refs.filter(|(c, _)| wanted(c)) {
            let text = match at {
                CredentialRef::Project(name) => format!("{name} (project)"),
                CredentialRef::Host(name) => name.to_string(),
                CredentialRef::Desktop(name, protocol) => format!("{name} ({protocol})"),
                CredentialRef::Jump(jump, name) => format!("{} (jump host for {name})", jump.label()),
            };
            if seen.insert((credential.as_str(), text.clone())) {
                uses.entry(credential).or_default().push(text);
            }
        }
        uses
    }

    /// Each Project's Credentials in sidebar order: its defaults, then each Host's SSH,
    /// Remote Desktop and Jump Host Credentials. Shared Credentials appear once per Project.
    pub fn credentials_by_project(&self) -> impl Iterator<Item = (&Project, Vec<&CredentialId>)> {
        let index = self.host_indices();
        self.projects.iter().map(move |project| {
            let hosts = project.hosts.iter().filter_map(|id| index.get(id.as_str())).map(|&i| &self.hosts[i]);
            let refs = project.credential_refs().chain(hosts.flat_map(Host::credential_refs));
            let mut seen = HashSet::new();
            (project, refs.map(|(id, _)| id).filter(|id| seen.insert(*id)).collect())
        })
    }

    /// Drop every reference to a deleted Credential. A Host that had it as its own asks
    /// instead of falling back to its Project's: that would send another password unasked.
    /// Returns whether anything changed.
    pub fn forget_credential(&mut self, credential: &str) -> bool {
        let mut changed = false;
        let mut clear = |c: &mut Option<CredentialId>| {
            if c.as_deref() == Some(credential) {
                *c = None;
                changed = true;
            }
        };
        for project in &mut self.projects {
            clear(&mut project.credential);
            project.jump_hosts.iter_mut().for_each(|j| clear(&mut j.credential));
        }
        for host in &mut self.hosts {
            [&mut host.rdp, &mut host.vnc].into_iter().flatten().for_each(|d| clear(&mut d.credential));
            clear(&mut host.ftp_server.credential);
            host.jump_hosts.iter_mut().for_each(|j| clear(&mut j.credential));
        }
        for host in self.hosts.iter_mut().filter(|h| h.credential.own().is_some_and(|c| c == credential)) {
            host.credential = Inherited::Off;
            changed = true;
        }
        changed
    }
}

/// The ids of the Hosts in `projects`.
fn host_ids<'a>(projects: impl IntoIterator<Item = &'a Project>) -> HashSet<&'a str> {
    projects.into_iter().flat_map(|p| &p.hosts).map(String::as_str).collect()
}

/// Move `items[from]` to insertion slot `index` among the items as they are now (0 is the
/// top, `items.len()` the bottom). Returns false when nothing changed.
fn move_to_slot<T>(items: &mut Vec<T>, from: usize, index: usize) -> bool {
    let index = index.min(items.len());
    if index == from || index == from + 1 {
        return false;
    }
    let item = items.remove(from);
    items.insert(if index > from { index - 1 } else { index }, item);
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppThemeSetting {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TerminalThemeSetting {
    #[default]
    Follow,
    Light,
    Dark,
}

/// What shows through Komando's window (Windows only).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WindowBackground {
    /// Nothing: the window paints its own background.
    Opaque,
    /// Windows 11 Mica: the desktop, blurred and tinted.
    Mica,
    /// The desktop and the windows behind, as they are.
    Transparent,
}

impl Default for WindowBackground {
    fn default() -> Self {
        if crate::platform::SUPPORTS_BACKDROP { Self::Mica } else { Self::Opaque }
    }
}

impl WindowBackground {
    pub const ALL: [WindowBackground; 3] = [Self::Opaque, Self::Mica, Self::Transparent];

    pub fn label(self) -> &'static str {
        match self {
            Self::Opaque => "Off",
            Self::Mica => "Blur (Mica)",
            Self::Transparent => "Transparent",
        }
    }
}

/// Where the minimap goes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MinimapPlacement {
    /// A column of its own, always shown, as in VS Code: output never runs underneath it.
    #[default]
    Beside,
    /// Laid over the output's right edge, shown after resting the pointer at that edge.
    Over,
}

/// The shortest auto-lock time Settings → Vault offers, in minutes.
pub const SHORTEST_AUTO_LOCK: u32 = 5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Dark, light, or follow Windows.
    pub app_theme: AppThemeSetting,
    pub terminal_theme: TerminalThemeSetting,
    /// The Theme (by id, see `theme::DARK_THEMES`) used in dark mode.
    pub dark_theme: String,
    /// The Theme (by id, see `theme::LIGHT_THEMES`) used in light mode.
    pub light_theme: String,
    /// The Terminal Colors (by id, see `theme::DARK_TERMINAL_COLORS`) of a dark terminal.
    /// `theme::MATCH_THEME` derives them from the dark Theme instead.
    pub dark_terminal_colors: String,
    /// The Terminal Colors (by id, see `theme::LIGHT_TERMINAL_COLORS`) of a light terminal.
    pub light_terminal_colors: String,
    /// Empty follows the selected Terminal Theme's bundled font; a name overrides it.
    pub font_family: String,
    pub font_size: f32,
    /// The weight of terminal text, 100 (thin) to 900 (black); 400 is regular.
    pub font_weight: u16,
    /// The weight of bold terminal text, 100 to 900; 700 is bold.
    pub bold_font_weight: u16,
    /// Lines of Scrollback each Session keeps.
    pub scrollback_lines: usize,
    /// Minutes of inactivity before the Vault locks, up to 7 days. 0 means it stays unlocked
    /// until Komando closes. Timed unlocks can be restored on the same Windows account.
    pub auto_lock_minutes: u32,
    /// The old "Stay unlocked" switch of the master password popover: off locked the Vault
    /// again once what asked for it had used it. Now `auto_lock_minutes` alone decides; read
    /// once by `load` (see `migrated`) and never written.
    #[serde(skip_serializing)]
    pub stay_unlocked: bool,
    /// The old single PuTTY-style clipboard switch, now `copy_on_select` with a right-click
    /// that pastes. Read once by `load` and never written.
    #[serde(skip_serializing)]
    pub putty_clipboard: bool,
    /// What the mouse and the clipboard do in the terminal.
    #[serde(flatten)]
    pub pointer: Pointer,
    /// Local keyboard selection instead of the shell's Ctrl+A and Shift navigation.
    pub windows_selection: bool,
    /// macOS: Option is the terminal's Meta key instead of typing characters.
    pub option_as_meta: bool,
    /// Draw what is typed in SSH and Telnet Sessions before the server echoes it.
    pub predictive_echo: PredictiveEcho,
    /// Connect an SSH or Telnet Session again by itself when its connection is lost, rather
    /// than wait for Enter (docs/adr/0025-reconnecting-on-its-own.md).
    pub auto_reconnect: bool,
    /// Whether SSH connections ask the server to compress their traffic
    /// (docs/adr/0026-ssh-compression-on-slow-links.md).
    pub ssh_compression: SshCompression,
    pub cursor_shape: TerminalCursor,
    pub cursor_blink: bool,
    /// Show the command rail: a mark at the terminal's left edge for each line entered.
    pub command_rail: bool,
    /// Keep the Command History: each Host's entered commands, with their time, on this PC, in
    /// plain text. Off unless switched on, as commands can hold secrets.
    pub command_history: bool,
    /// Show the minimap: the Scrollback in miniature on the terminal's right edge.
    pub minimap: bool,
    pub minimap_placement: MinimapPlacement,
    /// Over the output: how long the pointer rests at the right edge before the minimap opens.
    pub minimap_delay_ms: u32,
    /// Also show the minimap in Split View. Off, both panes give its room to output.
    pub minimap_in_split: bool,
    /// Highlight sets (by id) that are switched off.
    pub disabled_highlight_sets: Vec<String>,
    /// Highlight Rules color terminal output at all. Hosts and Projects can turn it off too.
    pub highlighting: bool,
    /// Highlight Rules also color full-screen programs (the alternate screen: vim, htop).
    pub highlight_full_screen: bool,
    /// What shows through Komando's background, on Windows.
    pub window_background: WindowBackground,
    /// The old Background blur switch, now `window_background`'s Mica. Read once by `load`
    /// and never written.
    #[serde(skip_serializing)]
    pub background_blur: bool,
    /// Hide minimized windows in the Windows notification area. Off unless switched on.
    pub minimize_to_tray: bool,
    /// Closing the window into the notification area (see `minimize_to_tray`) disconnects
    /// every Session. On unless switched off; minimizing leaves them running either way.
    pub disconnect_on_close_to_tray: bool,
    /// 0–100: how much of the backdrop (`window_background`) shows through.
    pub background_blur_intensity: u8,
    /// Look for a newer release on GitHub when Komando starts.
    pub check_for_updates: bool,
    /// Send the usage ping: once a day, an anonymous event so the developers can estimate how
    /// many people use Komando (see `crate::usage`). Off unless switched on, in the question
    /// after the first welcome tour or in Settings → Security & privacy.
    pub usage_ping: bool,
    /// Where the SSH Agent is (see `session::agent::Agent::from_setting`): empty finds the
    /// usual one, `none` switches it off, `pageant` picks Pageant, anything else is a socket or
    /// pipe path.
    pub ssh_agent: String,
    /// Preferred sidebar width in logical pixels, adjusted by dragging its divider.
    pub sidebar_width: f32,
    /// Start with the sidebar hidden, and float it out over the Sessions while the pointer
    /// rests at the window's left edge, like a browser's vertical tabs.
    pub sidebar_auto_hide: bool,
    /// How a sidebar row closes its Session without opening its menu.
    pub quick_close: QuickClose,
    /// Ask before a sidebar row's × or middle-click closes more than one Session.
    pub confirm_close_all: bool,
    /// List Bluetooth serial ports in the sidebar's Serial section. Off, they open by name
    /// from quick connect: most stay paired long after their device is out of reach.
    pub detect_bluetooth_serial: bool,
    /// Projects folded away in the sidebar, remembered across app launches.
    pub collapsed_projects: BTreeSet<ProjectId>,
    /// The SFTP browser lists files starting with a dot.
    pub sftp_show_hidden: bool,
    /// "Rename" in the SFTP browser's context menu (F2 renames either way).
    pub sftp_menu_rename: bool,
    /// "Copy to…" in the SFTP browser's context menu.
    pub sftp_menu_copy_to: bool,
    /// "Move to…" in the SFTP browser's context menu.
    pub sftp_menu_move_to: bool,
    /// RDP: ask the server for a desktop the size of the pane, and again when the pane changes
    /// size. Off, the server picks the size and the picture is scaled.
    pub rdp_fit_desktop: bool,
    /// VNC: leave other viewers of the desktop connected. Off asks the server for it alone.
    pub vnc_shared: bool,
    /// The welcome tour was shown (or skipped) and isn't offered again on start.
    pub onboarded: bool,
    /// The old "Restore tabs on start" switch, now `on_launch = RestoreTabs`. Read once by
    /// `load` and never written.
    #[serde(skip_serializing)]
    pub restore_tabs: bool,
    /// Presentation mode: the terminal's font size while presenting.
    pub presentation_font_size: f32,
    /// Presentation mode fills the screen.
    pub presentation_full_screen: bool,
    /// Presentation mode hides the sidebar (Ctrl+Shift+B still shows it).
    pub presentation_hide_sidebar: bool,
    /// Whether programs on a Host may copy to the clipboard, for Hosts without a choice of
    /// their own.
    pub remote_clipboard: RemoteClipboard,
    /// What Komando opens when it starts (kept last: serialized as a TOML table).
    pub on_launch: OnLaunch,
}

/// What Komando opens when it starts (Settings → General → Startup).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum OnLaunch {
    /// Open an empty window.
    #[default]
    Nothing,
    /// Reopen the tabs and windows that were open when Komando last closed.
    RestoreTabs,
    /// Open one Local Shell, by name (`project` is `None` for a standalone one).
    Shell {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        shell: String,
    },
    /// Open one Host session in a Project, with an explicit protocol.
    Host {
        project: ProjectId,
        host: String,
        #[serde(default)]
        protocol: Protocol,
    },
}

/// How a sidebar row closes the Session it stands for, as × does (Settings → General).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum QuickClose {
    /// A row's status dot or Session count turns into × on hover, and a middle-click on a
    /// row closes its Sessions.
    #[default]
    HoverAndMiddleClick,
    HoverOnly,
    MiddleClickOnly,
    /// Only × on a Session's own row, Ctrl+Shift+W and the menus close.
    Off,
}

impl QuickClose {
    pub const ALL: [QuickClose; 4] = [Self::HoverAndMiddleClick, Self::HoverOnly, Self::MiddleClickOnly, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::HoverAndMiddleClick => "Hover × and middle-click",
            Self::HoverOnly => "Hover × only",
            Self::MiddleClickOnly => "Middle-click only",
            Self::Off => "Off",
        }
    }

    /// The status dot turns into × while the pointer is over the row.
    pub fn on_hover(self) -> bool {
        matches!(self, Self::HoverAndMiddleClick | Self::HoverOnly)
    }

    pub fn on_middle_click(self) -> bool {
        matches!(self, Self::HoverAndMiddleClick | Self::MiddleClickOnly)
    }
}

/// What a right-click in the terminal does. With Ctrl or Shift held it always opens the menu.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RightClick {
    #[default]
    Menu,
    Paste,
    /// Copies the selection when there is one, otherwise pastes (as in Windows Terminal).
    CopyOrPaste,
}

/// What opens a link in the terminal's output.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LinkClick {
    #[default]
    Ctrl,
    Alt,
    /// A plain click that doesn't drag. Ctrl+click still opens one, also in programs that
    /// take the mouse.
    Click,
}

/// Predictive Echo: what is typed in an SSH or Telnet Session shows at once, dimmed, before the
/// server echoes it (docs/adr/0024-predictive-echo.md).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PredictiveEcho {
    Off,
    /// While the echo takes 30 ms or more.
    #[default]
    Auto,
    Always,
}

/// Whether an SSH connection compresses its traffic (docs/adr/0026-ssh-compression-on-slow-links.md).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SshCompression {
    Off,
    /// Each hop that took 30 ms or more to reach compresses; nearer ones don't.
    #[default]
    Auto,
    On,
}

/// Characters that end a word when double-clicking, besides tabs (see `Pointer::word_separators`).
pub const DEFAULT_WORD_SEPARATORS: &str = ",│`|:\"' ()[]{}<>";

/// The terminal's mouse and clipboard behavior (Settings → Terminal input).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pointer {
    pub right_click: RightClick,
    /// A middle-click pastes the clipboard, unless a program took the mouse.
    pub middle_click_paste: bool,
    /// Double-click selection stops at these characters. A tab always ends a word too.
    pub word_separators: String,
    pub link_click: LinkClick,
    /// Selecting text copies it.
    pub copy_on_select: bool,
    /// Copies of a selection also carry its colors and styles as HTML, for documents and mail.
    pub copy_formatting: bool,
    /// Copies of a selection leave out whitespace and line breaks at both ends.
    pub trim_copied: bool,
    /// Ask before pasting more than one line.
    pub confirm_multiline_paste: bool,
    /// Pasted line breaks become spaces, so a paste is one line.
    pub paste_single_line: bool,
    /// Mark pastes for programs that ask (bracketed paste), so the shell doesn't run them.
    pub bracketed_paste: bool,
}

impl Default for Pointer {
    fn default() -> Self {
        Self {
            right_click: RightClick::Menu,
            middle_click_paste: false,
            word_separators: DEFAULT_WORD_SEPARATORS.into(),
            link_click: LinkClick::Ctrl,
            copy_on_select: false,
            copy_formatting: false,
            trim_copied: true,
            confirm_multiline_paste: true,
            paste_single_line: false,
            bracketed_paste: true,
        }
    }
}

impl Pointer {
    /// PuTTY's habits: selecting copies and a right-click pastes.
    pub fn putty_style(&self) -> bool {
        self.copy_on_select && self.right_click == RightClick::Paste
    }

    pub fn set_putty_style(&mut self, on: bool) {
        self.copy_on_select = on;
        self.right_click = if on { RightClick::Paste } else { RightClick::Menu };
    }
}

/// The cursor used unless a terminal program requests its own style.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TerminalCursor {
    #[default]
    Line,
    Block,
    Underline,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            app_theme: AppThemeSetting::Dark,
            terminal_theme: TerminalThemeSetting::Follow,
            dark_theme: crate::theme::DEFAULT_THEME.into(),
            light_theme: crate::theme::DEFAULT_THEME.into(),
            dark_terminal_colors: crate::theme::DEFAULT_TERMINAL_COLORS.into(),
            light_terminal_colors: crate::theme::DEFAULT_TERMINAL_COLORS.into(),
            font_family: String::new(),
            font_size: 14.0,
            font_weight: 400,
            bold_font_weight: 700,
            scrollback_lines: 100_000,
            auto_lock_minutes: 0,
            stay_unlocked: true,
            putty_clipboard: false,
            pointer: Pointer::default(),
            windows_selection: false,
            option_as_meta: false,
            predictive_echo: PredictiveEcho::Auto,
            auto_reconnect: true,
            ssh_compression: SshCompression::Auto,
            cursor_shape: TerminalCursor::Line,
            cursor_blink: true,
            command_rail: true,
            command_history: false,
            minimap: true,
            minimap_placement: MinimapPlacement::Beside,
            minimap_delay_ms: 300,
            minimap_in_split: false,
            disabled_highlight_sets: vec![],
            highlighting: true,
            highlight_full_screen: false,
            window_background: WindowBackground::default(),
            background_blur: false,
            minimize_to_tray: false,
            disconnect_on_close_to_tray: true,
            background_blur_intensity: 100,
            check_for_updates: true,
            usage_ping: false,
            ssh_agent: String::new(),
            sidebar_width: 264.,
            sidebar_auto_hide: false,
            quick_close: QuickClose::default(),
            confirm_close_all: true,
            detect_bluetooth_serial: false,
            collapsed_projects: BTreeSet::new(),
            sftp_show_hidden: true,
            sftp_menu_rename: false,
            sftp_menu_copy_to: false,
            sftp_menu_move_to: false,
            rdp_fit_desktop: true,
            vnc_shared: true,
            onboarded: false,
            restore_tabs: false,
            presentation_font_size: 24.0,
            presentation_full_screen: true,
            presentation_hide_sidebar: true,
            remote_clipboard: RemoteClipboard::Ask,
            on_launch: OnLaunch::Nothing,
        }
    }
}

impl Settings {
    /// Whether Komando remembers and reopens the last open tabs on start.
    pub fn restores_tabs(&self) -> bool {
        self.on_launch == OnLaunch::RestoreTabs
    }
    pub const FILE: &'static str = "settings.toml";
    /// The newest layout of the file this version reads and writes (see [`DataVersion`]).
    pub const VERSION: DataVersion = 1;

    /// The saved settings, or the defaults on first run. A file that can't be read is kept
    /// aside (see [`Unreadable`]): saving the defaults over it would lose every setting made.
    pub fn load(dir: &Path) -> (Self, Option<Unreadable>) {
        match load_toml::<Self>(dir, Self::FILE, Self::VERSION, "your settings", "settings") {
            (Some(settings), unreadable) => (settings.migrated(), unreadable),
            (None, None) => (Self::default(), None),
            (None, Some(mut unreadable)) => {
                unreadable.message.push_str(" Settings are back to their defaults, with the anonymous daily ping off.");
                (Self::recovered(), Some(unreadable))
            }
        }
    }

    /// The defaults for someone whose settings file couldn't be read: not a first run, so no
    /// welcome tour (and so no usage question: the ping stays off, as by default).
    fn recovered() -> Self {
        Self { onboarded: true, ..Self::default() }
    }

    /// Settings saved by older versions, in today's terms.
    fn migrated(mut self) -> Self {
        // Locking right after use is now the shortest auto-lock.
        if !std::mem::replace(&mut self.stay_unlocked, true) && !(1..=SHORTEST_AUTO_LOCK).contains(&self.auto_lock_minutes) {
            self.auto_lock_minutes = SHORTEST_AUTO_LOCK;
        }
        if std::mem::take(&mut self.putty_clipboard) {
            self.pointer.set_putty_style(true);
        }
        if std::mem::take(&mut self.background_blur) && self.window_background == WindowBackground::Opaque {
            self.window_background = WindowBackground::Mica;
        }
        if std::mem::take(&mut self.restore_tabs) && self.on_launch == OnLaunch::Nothing {
            self.on_launch = OnLaunch::RestoreTabs;
        }
        self
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        save_toml(dir, Self::FILE, Self::VERSION, self)
    }

    /// Save, keeping what another Komando (one running as administrator, say) changed in the file
    /// since `seen`: only the settings changed here are written over it.
    pub fn save_changes(&self, dir: &Path, seen: &mut SettingsSeen) -> Result<()> {
        let path = dir.join(Self::FILE);
        let ours = toml::Table::try_from(self)?;
        with_file_lock(&path, || {
            let theirs = match file_revision(&path) {
                now if now == seen.revision => None,
                _ => fs::read_to_string(&path).ok().and_then(|text| text.parse::<toml::Table>().ok()),
            };
            // A later Komando saved it since this one started: as at start, it isn't saved over.
            if let Some(version) = theirs.as_ref().and_then(|t| t.get("version")?.as_integer())
                && version > i64::from(Self::VERSION)
            {
                let held = Held { path: path.clone(), newer: true };
                anyhow::bail!("{} {}. {}.", path.display(), held.why(), held.remedy());
            }
            seen.revision = match theirs {
                None => Some(save_toml_revision(dir, Self::FILE, Self::VERSION, self)?),
                Some(mut merged) => {
                    merged.remove("version");
                    for key in seen.settings.keys().filter(|key| !ours.contains_key(*key)) {
                        merged.remove(key);
                    }
                    for (key, value) in ours.iter().filter(|(key, value)| seen.settings.get(*key) != Some(*value)) {
                        merged.insert(key.clone(), value.clone());
                    }
                    save_toml(dir, Self::FILE, Self::VERSION, &merged)?;
                    // It holds more than this one knows of: merged again the next time.
                    None
                }
            };
            Ok(())
        })?;
        seen.settings = ours;
        Ok(())
    }
}

/// The settings as this Komando last read or saved them, to tell its own changes from another's
/// (see [`Settings::save_changes`]).
#[derive(Default)]
pub struct SettingsSeen {
    /// The file's revision while it holds just `settings`.
    revision: Option<u64>,
    settings: toml::Table,
}

impl SettingsSeen {
    /// `settings`, just loaded from `dir`.
    pub fn new(dir: &Path, settings: &Settings) -> Self {
        let settings = toml::Table::try_from(settings).unwrap_or_default();
        Self { revision: file_revision(&dir.join(Settings::FILE)), settings }
    }
}

/// A tab remembered for Restore tabs on start: what it opened. A `name` written by an earlier
/// Komando, which could rename Sessions, is ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SavedTab {
    /// A Host's SSH terminal.
    Host {
        project: ProjectId,
        host: String,
    },
    /// A Host's files over SFTP.
    Files {
        project: ProjectId,
        host: String,
    },
    /// A Host's terminal over Telnet.
    Telnet {
        project: ProjectId,
        host: String,
    },
    /// A Host's files over FTP.
    Ftp {
        project: ProjectId,
        host: String,
    },
    /// A Local Shell, by name; `project` is `None` for a standalone one.
    Shell {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        shell: String,
    },
}

/// The open tabs, shared by every window, and the windows that showed them, kept up to date
/// while Restore tabs on start is on, so a crash or a closed window leaves the last set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenTabs {
    pub tabs: Vec<SavedTab>,
    /// Index into `tabs` of the tab the first window showed. Komando read only this before it
    /// had several windows, and still writes it for those versions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<usize>,
    /// The windows that were open, in the order they were opened. Empty in a file from before
    /// Komando had several windows: its one window then shows `active`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<SavedWindow>,
}

/// A window remembered for Restore tabs on start: where it was, and what it showed. Its place
/// is in logical pixels on the whole desktop, as gpui's `WindowBounds` has it: for a
/// maximized or full screen window, the place it goes back to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindow {
    /// Index into `tabs` of the tab it showed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<usize>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(skip_serializing_if = "SavedWindowState::is_windowed")]
    pub state: SavedWindowState,
    /// Two tabs side by side, shown while either is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<SavedSplit>,
}

/// How a remembered window was shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SavedWindowState {
    #[default]
    Windowed,
    Maximized,
    FullScreen,
}

impl SavedWindowState {
    fn is_windowed(&self) -> bool {
        *self == Self::Windowed
    }
}

/// A remembered window's split: indices into `tabs`, and the left pane's share of the width.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedSplit {
    pub left: usize,
    pub right: usize,
    pub ratio: f32,
}

impl OpenTabs {
    pub const FILE: &'static str = "tabs.toml";
    /// The newest layout of the file this version reads and writes (see [`DataVersion`]).
    /// 2: Files tabs (`kind = "files"`), which an older Komando can't read.
    /// 3: Telnet and FTP tabs (`kind = "telnet"`, `kind = "ftp"`).
    /// Still 3 with `windows`: an older Komando ignores them and reopens the tabs in one
    /// window showing `active`, the first window's tab, as before. It leaves the windows out
    /// when it saves, which only loses where they were; raising the version would instead
    /// stop it remembering the tabs at all.
    pub const VERSION: DataVersion = 3;

    /// The tabs last saved; none when the file is missing. A file that can't be read is kept
    /// aside (see [`Unreadable`]) rather than silently replaced by the next save.
    pub fn load(dir: &Path) -> (Self, Option<Unreadable>) {
        let (tabs, unreadable) = load_toml(dir, Self::FILE, Self::VERSION, "the tabs to restore", "the open tabs");
        (tabs.unwrap_or_default(), unreadable)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        save_toml(dir, Self::FILE, Self::VERSION, self)
    }

    /// Whether a later Komando wrote the tabs file: then it is neither saved over nor removed.
    /// Only looks; a file that can't be read is left for [`OpenTabs::load`] to deal with.
    pub fn written_by_newer(dir: &Path) -> bool {
        fs::read_to_string(dir.join(Self::FILE))
            .ok()
            .is_some_and(|text| matches!(parse_toml::<Self>(&text, Self::VERSION), Ok(Versioned::Newer { .. })))
    }

    /// Forget the tabs, when Restore tabs on start is switched off.
    pub fn clear(dir: &Path) -> Result<()> {
        Ok(ignore_not_found(fs::remove_file(dir.join(Self::FILE)))?)
    }
}

/// The font weights a setting accepts, as CSS and OpenType number them.
pub const FONT_WEIGHTS: std::ops::RangeInclusive<u16> = 100..=900;

/// A font weight typed into Settings: a whole number from 100 to 900.
pub fn parse_font_weight(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|w| FONT_WEIGHTS.contains(w))
}

/// Shells offered when a Project defines none of its own.
pub fn default_shells() -> Vec<LocalShell> {
    #[cfg(windows)]
    {
        let mut shells = Vec::new();
        if pwsh_installed() {
            shells.push(LocalShell { name: "PowerShell 7".into(), program: "pwsh.exe".into(), args: vec!["-NoLogo".into()], icon: None, hidden: false });
        }
        shells.push(LocalShell { name: "Windows PowerShell".into(), program: "powershell.exe".into(), args: vec!["-NoLogo".into()], icon: None, hidden: false });
        shells.push(LocalShell { name: "Command Prompt".into(), program: "cmd.exe".into(), args: vec![], icon: None, hidden: false });
        for name in crate::wsl::distributions() {
            shells.push(LocalShell { name: format!("{name} (WSL)"), program: "wsl.exe".into(), args: vec!["--distribution".into(), name.clone()], ..LocalShell::default() });
        }
        shells
    }
    #[cfg(not(windows))]
    {
        // Cache the probed login shell once per process so sidebar renders don't `stat()`
        // `$SHELL` on every frame.
        static DEFAULT_UNIX_SHELL: std::sync::OnceLock<LocalShell> = std::sync::OnceLock::new();
        let shell = DEFAULT_UNIX_SHELL.get_or_init(|| {
            let program = unix_shell(std::env::var_os("SHELL"));
            let name = Path::new(&program)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "shell".into());
            // macOS terminals start a login shell, which reads ~/.zprofile (Homebrew's PATH is
            // set there); apps opened from Finder don't inherit a terminal's environment.
            let args = if cfg!(target_os = "macos") { vec!["-l".into()] } else { Vec::new() };
            LocalShell { name, program, args, ..LocalShell::default() }
        });
        vec![shell.clone()]
    }
}

/// The login shell offered on Linux and macOS. A `$SHELL` that is unset, empty, relative or
/// missing would fail every new Local Session, so the system's usual shell stands in for it
/// (zsh on macOS, bash elsewhere), or `/bin/sh`, which every Unix has.
#[cfg(not(windows))]
fn unix_shell(from_env: Option<std::ffi::OsString>) -> String {
    let usable = |path: &Path| path.is_absolute() && path.is_file();
    let usual = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" };
    match from_env {
        Some(shell) if usable(Path::new(&shell)) => shell.to_string_lossy().into_owned(),
        _ if usable(Path::new(usual)) => usual.into(),
        _ => "/bin/sh".into(),
    }
}

/// Whether PowerShell 7 was found on PATH, once looked for. The detected shells are worked out
/// whenever the sidebar is drawn, which is every frame (output included), and looking along
/// PATH checks a file in each of its folders; like WSL's distributions, it is looked for again
/// only when the detected shells are restored.
#[cfg(windows)]
static PWSH: std::sync::RwLock<Option<bool>> = std::sync::RwLock::new(None);

#[cfg(windows)]
fn pwsh_installed() -> bool {
    if let Some(found) = *PWSH.read().unwrap() {
        return found;
    }
    *PWSH.write().unwrap().get_or_insert_with(|| which("pwsh.exe"))
}

#[cfg(windows)]
fn refresh_pwsh() {
    *PWSH.write().unwrap() = Some(which("pwsh.exe"));
}

#[cfg(windows)]
fn which(exe: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(exe).is_file()))
        .unwrap_or(false)
}

/// A scanner can temporarily hold a downloaded file open without allowing a rename on
/// Windows. Retry access-denied, sharing and lock violations for up to three seconds.
pub fn rename_with_retries(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 32 | 33)) && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Err(err) => return Err(err),
        }
    }
}

/// What a data file holds, as a fingerprint: another Komando window saving it changes it.
/// `None` when there is no file (or it can't be read).
pub fn file_revision(path: &Path) -> Option<u64> {
    fs::read(path).ok().map(|bytes| bytes_revision(&bytes))
}

fn bytes_revision(bytes: &[u8]) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Run `f` holding the lock that Komando windows take on the data file at `path` (beside it,
/// as `<file>.lock`): another window's check and write can't come between this one's.
pub fn with_file_lock<T>(path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    let lock = path.with_file_name(name);
    if let Some(dir) = lock.parent() {
        create_private_dir(dir)?;
    }
    let file = private_file_options().write(true).create(true).truncate(false).open(&lock).with_context(|| format!("opening {}", lock.display()))?;
    file.lock().with_context(|| format!("locking {}", lock.display()))?;
    // Unlocked when `file` closes, also on a panic.
    f()
}

/// Rename `from` to `to` only if nothing is at `to`: otherwise it fails with
/// `ErrorKind::AlreadyExists` and leaves both alone. Unlike checking first, something put at
/// `to` in the meantime is never replaced. Retries as [`rename_with_retries`] does on Windows.
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match rename_no_replace_once(from, to) {
            Err(err) if cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 32 | 33)) && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            result => return result,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_no_replace_once(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput));
    let (cfrom, cto) = (c(from)?, c(to)?);
    // SAFETY: both are valid NUL-terminated paths that outlive the call.
    #[cfg(target_os = "linux")]
    let done = unsafe { libc::renameat2(libc::AT_FDCWD, cfrom.as_ptr(), libc::AT_FDCWD, cto.as_ptr(), libc::RENAME_NOREPLACE) };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let done = unsafe { libc::renamex_np(cfrom.as_ptr(), cto.as_ptr(), libc::RENAME_EXCL) };
    if done == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        // A filesystem (or kernel) that can't do it atomically: the next best thing.
        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP) => rename_after_check(from, to),
        _ => Err(err),
    }
}

/// `path` in the form Windows takes at any length (`\\?\C:\...`), where it otherwise refuses one over
/// 260 characters. std's own file functions do this themselves.
#[cfg(windows)]
fn verbatim(path: &Path) -> std::io::Result<std::ffi::OsString> {
    use std::path::{Component, Prefix};
    let path = std::path::absolute(path)?;
    let Some(Component::Prefix(prefix)) = path.components().next() else { return Ok(path.into()) };
    let mut long = match prefix.kind() {
        Prefix::Disk(_) => std::ffi::OsString::from(r"\\?\"),
        Prefix::UNC(server, share) => {
            let mut long = std::ffi::OsString::from(r"\\?\UNC\");
            long.push(server);
            long.push(r"\");
            long.push(share);
            // What follows the share, with its leading separator.
            long.push(path.components().skip(1).collect::<PathBuf>());
            return Ok(long);
        }
        _ => return Ok(path.into()),
    };
    long.push(path);
    Ok(long)
}

#[cfg(windows)]
fn rename_no_replace_once(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
    use windows::core::PCWSTR;
    let wide = |p: &Path| Ok::<_, std::io::Error>(verbatim(p)?.encode_wide().chain(Some(0)).collect::<Vec<u16>>());
    let (wfrom, wto) = (wide(from)?, wide(to)?);
    // Without MOVEFILE_REPLACE_EXISTING, which std's rename passes, it fails on an existing `to`.
    // SAFETY: both are valid NUL-terminated wide strings that outlive the call.
    match unsafe { MoveFileExW(PCWSTR(wfrom.as_ptr()), PCWSTR(wto.as_ptr()), MOVE_FILE_FLAGS(0)) } {
        Ok(()) => Ok(()),
        // ERROR_FILE_EXISTS, ERROR_ALREADY_EXISTS.
        Err(err) if matches!(err.code().0 as u32 & 0xFFFF, 80 | 183) => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(err) => Err(std::io::Error::from_raw_os_error((err.code().0 as u32 & 0xFFFF) as i32)),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_no_replace_once(from: &Path, to: &Path) -> std::io::Result<()> {
    rename_after_check(from, to)
}

#[cfg_attr(windows, allow(dead_code))]
fn rename_after_check(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

/// The outcome of removing something, where one that was already gone counts as removed.
pub fn ignore_not_found(removed: std::io::Result<()>) -> std::io::Result<()> {
    match removed {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Remove the files in `dir` that `ours` accepts and that were last changed more than `age`
/// ago. Best effort: a file that can't be checked or removed is left for a later try.
pub fn remove_older_than(dir: &Path, age: std::time::Duration, ours: impl Fn(&Path) -> bool) {
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(age) else { return };
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let stale = || entry.metadata().is_ok_and(|meta| meta.is_file() && meta.modified().is_ok_and(|at| at < cutoff));
        if ours(&path) && stale() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Create `dir`, and any folder above it that is missing, for Komando's private data. On
/// Linux and macOS only the user may open it, as Hosts, Credentials and Command History are
/// inside; one an earlier version made is closed too. Windows keeps the folder's inherited
/// permissions.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        // Best effort: a `KOMANDO_HOME` the user doesn't own still works as before.
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Options that create a file only the user may read on Linux and macOS, for Komando's
/// private data. The mode applies to a new file only. Windows keeps the folder's permissions.
pub fn private_file_options() -> fs::OpenOptions {
    #[allow(unused_mut)]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Open `path` to add to its end, creating it as a private file (see
/// [`private_file_options`]). One an earlier version left readable by others is closed too.
pub fn open_private_append(path: &Path) -> std::io::Result<fs::File> {
    let file = private_file_options().create(true).append(true).open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Best effort, as for the folder: a file the user doesn't own can still be added to.
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Rename `path` to a dated `.broken-…` name beside it, or copy it there when it can't be
/// renamed (another program has it open, or the folder refuses renames).
fn set_aside(path: &Path, rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>) -> Result<PathBuf> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".broken-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    let aside = path.with_file_name(name);
    let Err(rename_err) = rename(path, &aside) else { return Ok(aside) };
    match fs::copy(path, &aside) {
        Ok(_) => Ok(aside),
        Err(copy_err) => {
            // A half-written copy isn't one.
            let _ = fs::remove_file(&aside);
            Err(anyhow::anyhow!("moving it failed ({rename_err}), and so did copying it ({copy_err})"))
                .with_context(|| format!("keeping {} as {}", path.display(), aside.display()))
        }
    }
}

/// The layout of one of Komando's data files, written into it as `version`, so a later
/// Komando can tell what it reads and an earlier one knows not to save over a file it can't
/// fully understand. Raise a file's version when an older Komando would lose or misread
/// something in it (a renamed field, a new enum value); new optional fields don't need it.
/// Files from before versions were written count as version 1.
pub type DataVersion = u32;

/// Save `value` as the TOML file `file` in Komando's private folder `dir`, creating the folder
/// when it is missing. `version` comes first in the file (see [`DataVersion`]).
pub(crate) fn save_toml(dir: &Path, file: &str, version: DataVersion, value: &impl Serialize) -> Result<()> {
    save_toml_revision(dir, file, version, value).map(|_| ())
}

/// [`save_toml`], giving the [`file_revision`] of what it wrote.
pub(crate) fn save_toml_revision(dir: &Path, file: &str, version: DataVersion, value: &impl Serialize) -> Result<u64> {
    create_private_dir(dir)?;
    let text = format!("version = {version}\n\n{}", toml::to_string_pretty(value)?);
    write_atomic(&dir.join(file), text.as_bytes())?;
    Ok(bytes_revision(text.as_bytes()))
}

/// What a data file holds, by its version.
#[derive(Debug, PartialEq)]
pub(crate) enum Versioned<T> {
    /// Written by this version of Komando or an earlier one.
    Known(T),
    /// Written by a later Komando (`version`): `value` is what this one could read of it,
    /// `None` when it couldn't read it at all.
    Newer { version: DataVersion, value: Option<T> },
}

/// Parse a TOML data file whose newest known layout is `current` (see [`DataVersion`]).
pub(crate) fn parse_toml<T: serde::de::DeserializeOwned>(text: &str, current: DataVersion) -> Result<Versioned<T>> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        version: Option<i64>,
    }
    let header: Header = toml::from_str(text)?;
    let version = match header.version {
        None => 1,
        Some(version) => DataVersion::try_from(version).ok().filter(|v| *v >= 1).with_context(|| format!("unknown version {version}"))?,
    };
    if version > current {
        return Ok(Versioned::Newer { version, value: toml::from_str(text).ok() });
    }
    Ok(Versioned::Known(toml::from_str(text)?))
}

/// Read the text file at `path`. On Windows a virus scanner or backup program can have it open for
/// a moment: that is waited out, for about a second, rather than taken for a broken file.
fn read_with_retries(path: &Path) -> std::io::Result<String> {
    let mut tries = 0;
    loop {
        match fs::read_to_string(path) {
            Err(err) if cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 32 | 33)) && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// Read the TOML file `file` in `dir`, whose newest known layout is `current`: `None` when it is
/// missing, as on first run. One that can't be read or parsed is kept aside, as saving over it
/// would lose what it holds; one a later Komando wrote is read as far as possible and left as
/// it is. Either way the [`Unreadable`] says so; `what` and `changes` are as for
/// [`Unreadable::keep`].
pub(crate) fn load_toml<T: serde::de::DeserializeOwned>(
    dir: &Path,
    file: &str,
    current: DataVersion,
    what: &str,
    changes: &str,
) -> (Option<T>, Option<Unreadable>) {
    let path = dir.join(file);
    let err = match read_with_retries(&path) {
        // Komando never writes an empty file, but a power cut or a full disk can leave one.
        Ok(text) if text.trim().is_empty() => anyhow::anyhow!("the file is empty"),
        Ok(text) => match parse_toml(&text, current) {
            Ok(Versioned::Known(value)) => return (Some(value), None),
            Ok(Versioned::Newer { version, value }) => {
                return (value, Some(Unreadable::newer(&path, version, current, what, changes)));
            }
            Err(err) => err,
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (None, None),
        Err(err) => anyhow::Error::from(err),
    };
    (None, Some(Unreadable::keep(&path, &err, what, changes)))
}

/// A data file Komando couldn't read at start, so the user can be told and their file isn't
/// replaced by the next save of what stands in for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Unreadable {
    /// For the user: what went wrong, and where the file was kept.
    pub message: String,
    /// The file when it is left where it is, so nothing may be saved over it this run.
    pub in_place: Option<Held>,
}

/// A data file Komando leaves as it is this run, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub path: PathBuf,
    /// A later Komando wrote it. Otherwise it couldn't be read, nor moved or copied aside.
    pub newer: bool,
}

impl Held {
    /// Why it isn't saved over, to follow its path: "couldn't be read at start".
    pub fn why(&self) -> &'static str {
        if self.newer { "was saved by a newer version of Komando" } else { "couldn't be read at start" }
    }

    /// What the user can do about it.
    pub fn remedy(&self) -> &'static str {
        if self.newer { "Update Komando to save changes again" } else { "Fix or move it, then restart Komando" }
    }
}

impl Unreadable {
    /// The file at `path`, `version`, was written by a later Komando than this one, which knows
    /// up to `current`. It is left as it is: it isn't broken, and saving over it would lose what
    /// this version can't read.
    pub fn newer(path: &Path, version: DataVersion, current: DataVersion, what: &str, changes: &str) -> Self {
        log::warn!("{} is version {version}; this Komando reads up to {current}", path.display());
        Self {
            message: format!(
                "A newer version of Komando saved {what}. Changes to {changes} won't be saved, so {} isn't replaced. \
                 Update Komando to save changes again.",
                path.display()
            ),
            in_place: Some(Held { path: path.to_path_buf(), newer: true }),
        }
    }

    /// Keep the file at `path`, which couldn't be read (`err`), out of the next save's way: move
    /// it to a dated `.broken-…` name beside it, or copy it there. `what` names its contents for
    /// the user ("your settings"), `changes` what won't be saved when it can't be kept.
    pub fn keep(path: &Path, err: &anyhow::Error, what: &str, changes: &str) -> Self {
        Self::keep_with(path, err, what, changes, rename_with_retries)
    }

    fn keep_with(
        path: &Path,
        err: &anyhow::Error,
        what: &str,
        changes: &str,
        rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Self {
        log::error!("{}: {err:#}", path.display());
        match set_aside(path, rename) {
            Ok(aside) => Self {
                message: format!("Couldn't read {what} ({err:#}). The file was kept as {}.", aside.display()),
                in_place: None,
            },
            Err(aside_err) => {
                log::error!("{aside_err:#}");
                Self {
                    message: format!(
                        "Couldn't read {what} ({err:#}). Changes to {changes} won't be saved, so {} isn't replaced. \
                         Fix or move it, then restart Komando.",
                        path.display()
                    ),
                    in_place: Some(Held { path: path.to_path_buf(), newer: false }),
                }
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Makes `write_atomic` fail on this thread, so tests can check what a failed save leaves.
    pub(crate) static FAIL_WRITES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Write via a temporary file and rename, so a crash never leaves a half-written file.
/// The file is private (see [`private_file_options`]), so one an earlier version left
/// readable by others is closed on its next save.
///
/// Where `path` is a link (into a folder of dotfiles), the file it leads to is replaced, not the
/// link: that would leave the user's own copy behind without a word.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    #[cfg(test)]
    if FAIL_WRITES.with(std::cell::Cell::get) {
        anyhow::bail!("writing {} failed for a test", path.display());
    }
    let linked = path.is_symlink().then(|| fs::canonicalize(path).ok()).flatten();
    let path = linked.as_deref().unwrap_or(path);
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // Unique per write and per process, so two windows saving the same file never share a temp.
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".{}.{unique}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let written = (|| {
        let mut file = private_file_options().write(true).create(true).truncate(true).open(&tmp)?;
        file.write_all(bytes)?;
        // On disk before the rename, so a power cut can't leave an empty file in its place.
        file.sync_all()
    })()
    .with_context(|| format!("writing {}", tmp.display()))
    .and_then(|()| rename_with_retries(&tmp, path).with_context(|| format!("replacing {}", path.display())));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    /// Restore tabs switched on or off leaves alone a tabs file a later Komando wrote.
    /// Two Komandos run at once when a shell is opened as administrator, each with its own copy.
    #[test]
    fn settings_changed_by_another_komando_are_kept() {
        let dir = std::env::temp_dir().join(format!("komando-settings-shared-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        Settings::default().save(&dir).unwrap();
        let open = || {
            let settings = Settings::load(&dir).0;
            let seen = SettingsSeen::new(&dir, &settings);
            (settings, seen)
        };
        let ((mut main, mut main_seen), (mut admin, mut admin_seen)) = (open(), open());
        main.on_launch = OnLaunch::Shell { project: None, shell: "pwsh".into() };
        main.font_family = "Main".into();
        main.save_changes(&dir, &mut main_seen).unwrap();
        admin.collapsed_projects.insert("p".into());
        admin.save_changes(&dir, &mut admin_seen).unwrap();
        // What the other changed stays, however often this one saves.
        admin.font_family = "Admin".into();
        admin.save_changes(&dir, &mut admin_seen).unwrap();
        let saved = Settings::load(&dir).0;
        assert_eq!((&saved.on_launch, saved.font_family.as_str()), (&main.on_launch, "Admin"));
        assert!(saved.collapsed_projects.contains("p"));
        // Set back to its default, which the file may leave out.
        main.on_launch = OnLaunch::Nothing;
        main.save_changes(&dir, &mut main_seen).unwrap();
        let saved = Settings::load(&dir).0;
        assert_eq!((&saved.on_launch, saved.font_family.as_str()), (&OnLaunch::Nothing, "Admin"));
        assert!(saved.collapsed_projects.contains("p"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_a_newer_komando_saved_meanwhile_are_not_saved_over() {
        let dir = std::env::temp_dir().join(format!("komando-settings-newer-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        Settings::default().save(&dir).unwrap();
        let mut settings = Settings::load(&dir).0;
        let mut seen = SettingsSeen::new(&dir, &settings);
        let newer = format!("version = {}
font_size = 20.0
something_new = \"x\"
", Settings::VERSION + 1);
        fs::write(dir.join(Settings::FILE), &newer).unwrap();
        settings.font_family = "Main".into();
        let err = settings.save_changes(&dir, &mut seen).unwrap_err();
        assert!(err.to_string().contains("newer version of Komando"), "{err}");
        assert_eq!(fs::read_to_string(dir.join(Settings::FILE)).unwrap(), newer);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tabs_file_from_a_newer_komando_is_recognized() {
        let dir = std::env::temp_dir().join(format!("komando-newer-tabs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!super::OpenTabs::written_by_newer(&dir), "no file");
        super::OpenTabs::default().save(&dir).unwrap();
        assert!(!super::OpenTabs::written_by_newer(&dir), "this version's");
        std::fs::write(dir.join(super::OpenTabs::FILE), format!("version = {}\n", super::OpenTabs::VERSION + 1)).unwrap();
        assert!(super::OpenTabs::written_by_newer(&dir));
        std::fs::write(dir.join(super::OpenTabs::FILE), "not [ TOML").unwrap();
        assert!(!super::OpenTabs::written_by_newer(&dir), "unreadable is for load to handle");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Never over a file that is there: a download finishing must not replace one that
    /// appeared after its name was picked.
    #[test]
    fn renaming_without_replacing() {
        let dir = std::env::temp_dir().join(format!("komando-no-replace-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("download.part"), dir.join("download"));
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&to, "theirs").unwrap();
        assert_eq!(super::rename_no_replace(&from, &to).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "theirs");
        std::fs::remove_file(&to).unwrap();
        super::rename_no_replace(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "new");
        assert!(!from.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn long_paths_are_given_to_windows_in_the_form_that_takes_any_length() {
        let of = |path: &str| super::verbatim(std::path::Path::new(path)).unwrap().into_string().unwrap();
        assert_eq!(of(r"C:\Users\ana\a.txt"), r"\\?\C:\Users\ana\a.txt");
        assert_eq!(of("C:/Users/ana/a.txt"), r"\\?\C:\Users\ana\a.txt");
        assert_eq!(of(r"\\nas\files\ana\a.txt"), r"\\?\UNC\nas\files\ana\a.txt");
        assert_eq!(of(r"\\?\C:\a.txt"), r"\\?\C:\a.txt");
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn saved_files_and_their_folder_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("komando-private-{}", uuid::Uuid::new_v4()));
        let nested = dir.join("history");
        super::create_private_dir(&nested).unwrap();
        assert_eq!(mode(&dir), 0o700, "a new data folder");
        assert_eq!(mode(&nested), 0o700, "a new folder inside it");

        // As an earlier version left them: readable by everyone.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let saved = dir.join("library.toml");
        std::fs::write(&saved, "old").unwrap();
        std::fs::set_permissions(&saved, std::fs::Permissions::from_mode(0o644)).unwrap();
        let appended = nested.join("web.jsonl");
        std::fs::write(&appended, "old\n").unwrap();
        std::fs::set_permissions(&appended, std::fs::Permissions::from_mode(0o644)).unwrap();

        super::create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700, "an existing folder is closed");
        super::write_atomic(&saved, b"new").unwrap();
        assert_eq!(mode(&saved), 0o600, "a saved file replaces the open one");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "new");
        drop(super::open_private_append(&appended).unwrap());
        assert_eq!(mode(&appended), 0o600, "a file added to is closed");
        let fresh = nested.join("new.jsonl");
        drop(super::open_private_append(&fresh).unwrap());
        assert_eq!(mode(&fresh), 0o600, "a new file added to");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_data_file_is_saved_where_the_link_leads() {
        let dir = std::env::temp_dir().join(format!("komando-linked-{}", uuid::Uuid::new_v4()));
        let (data, dotfiles) = (dir.join("Komando"), dir.join("dotfiles"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&dotfiles).unwrap();
        std::fs::write(dotfiles.join("settings.toml"), "old").unwrap();
        let link = data.join("settings.toml");
        std::os::unix::fs::symlink("../dotfiles/settings.toml", &link).unwrap();
        super::write_atomic(&link, b"new").unwrap();
        assert!(link.is_symlink(), "the link stays");
        assert_eq!(std::fs::read_to_string(dotfiles.join("settings.toml")).unwrap(), "new");
        assert_eq!(std::fs::read_dir(&dotfiles).unwrap().count(), 1, "nothing else is left there");

        // A link that leads nowhere can't be followed: saving still works.
        std::fs::remove_file(dotfiles.join("settings.toml")).unwrap();
        super::write_atomic(&link, b"newer").unwrap();
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "newer");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tab_saved_with_a_session_name_still_opens() {
        // Written by a Komando that could rename Sessions.
        let text = "version = 2\nactive = 0\n\n[[tabs]]\nkind = \"host\"\nproject = \"prod\"\nhost = \"web01\"\nname = \"logs\"\n";
        let tabs: OpenTabs = toml_0_8::from_str(text).unwrap();
        assert_eq!(tabs.tabs, vec![SavedTab::Host { project: "prod".into(), host: "web01".into() }]);
    }

    #[test]
    fn open_tabs_survive_a_relaunch() {
        let dir = std::env::temp_dir().join(format!("komando-open-tabs-{}", uuid::Uuid::new_v4()));
        assert_eq!(OpenTabs::load(&dir), (OpenTabs::default(), None));
        let tabs = OpenTabs {
            tabs: vec![
                SavedTab::Shell { project: None, shell: "PowerShell 7".into() },
                SavedTab::Host { project: "prod".into(), host: "web01".into() },
                SavedTab::Shell { project: Some("prod".into()), shell: "bash".into() },
            ],
            active: Some(1),
            ..OpenTabs::default()
        };
        tabs.save(&dir).unwrap();
        assert_eq!(OpenTabs::load(&dir), (tabs, None));
        OpenTabs::clear(&dir).unwrap();
        OpenTabs::clear(&dir).unwrap();
        assert_eq!(OpenTabs::load(&dir), (OpenTabs::default(), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two windows: the first maximized with a split, the second at a place of its own.
    fn two_saved_windows() -> OpenTabs {
        OpenTabs {
            tabs: vec![
                SavedTab::Host { project: "prod".into(), host: "web01".into() },
                SavedTab::Shell { project: None, shell: "bash".into() },
                SavedTab::Files { project: "prod".into(), host: "db01".into() },
            ],
            active: Some(1),
            windows: vec![
                SavedWindow {
                    active: Some(1),
                    x: 0.,
                    y: 0.,
                    width: 1280.,
                    height: 800.,
                    state: SavedWindowState::Maximized,
                    split: Some(SavedSplit { left: 0, right: 1, ratio: 0.375 }),
                },
                SavedWindow { active: Some(2), x: -1600.5, y: 120., width: 900., height: 600., ..SavedWindow::default() },
            ],
        }
    }

    #[test]
    fn open_windows_survive_a_relaunch() {
        let dir = std::env::temp_dir().join(format!("komando-open-windows-{}", uuid::Uuid::new_v4()));
        let tabs = two_saved_windows();
        tabs.save(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join(OpenTabs::FILE)).unwrap();
        assert!(text.starts_with(&format!("version = {}\n", OpenTabs::VERSION)), "{text}");
        assert!(text.contains("state = \"maximized\""), "{text}");
        assert_eq!(text.matches("state =").count(), 1, "windowed is left out: {text}");
        assert_eq!(OpenTabs::load(&dir), (tabs, None));
        let full_screen = OpenTabs {
            windows: vec![SavedWindow {
                state: SavedWindowState::FullScreen,
                width: 1024.,
                height: 768.,
                ..SavedWindow::default()
            }],
            ..OpenTabs::default()
        };
        full_screen.save(&dir).unwrap();
        assert_eq!(OpenTabs::load(&dir), (full_screen, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tabs_saved_before_windows_were_remembered_still_open() {
        let text = "version = 3\nactive = 1\n\n[[tabs]]\nkind = \"host\"\nproject = \"prod\"\nhost = \"web01\"\n\n\
                    [[tabs]]\nkind = \"telnet\"\nproject = \"prod\"\nhost = \"sw01\"\n";
        let Versioned::Known(tabs) = parse_toml::<OpenTabs>(text, OpenTabs::VERSION).unwrap() else {
            panic!("not this version's")
        };
        assert_eq!(tabs.tabs.len(), 2);
        assert_eq!(tabs.active, Some(1));
        assert!(tabs.windows.is_empty());
    }

    #[test]
    fn an_older_komando_reopens_the_first_windows_tabs() {
        // `OpenTabs` as Komando had it before it remembered windows, read with its TOML parser.
        #[derive(Debug, Default, PartialEq, Deserialize)]
        #[serde(default)]
        struct Before {
            tabs: Vec<SavedTab>,
            active: Option<usize>,
        }
        let tabs = two_saved_windows();
        let text = format!("version = {}\n\n{}", OpenTabs::VERSION, toml::to_string_pretty(&tabs).unwrap());
        let before: Before = toml_0_8::from_str(&text).unwrap();
        assert_eq!(before, Before { tabs: tabs.tabs.clone(), active: Some(1) });
    }

    #[test]
    fn files_from_before_versions_read_as_version_1() {
        assert_eq!(parse_toml::<OpenTabs>("active = 2", 1).unwrap(), Versioned::Known(OpenTabs { active: Some(2), ..OpenTabs::default() }));
        assert_eq!(parse_toml::<OpenTabs>("version = 1\nactive = 2", 1).unwrap(), Versioned::Known(OpenTabs { active: Some(2), ..OpenTabs::default() }));
        for bad in ["version = 0", "version = -1", "version = \"2\"", "version = 1.5"] {
            assert!(parse_toml::<OpenTabs>(bad, 1).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_from_a_newer_komando_is_read_but_never_saved_over() {
        let dir = std::env::temp_dir().join(format!("komando-newer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(Settings::FILE);
        // Readable apart from what is new: what can be read is used.
        let newer = "version = 2\nusage_ping = false\nsomething_new = \"x\"\n";
        std::fs::write(&path, newer).unwrap();
        let (settings, unreadable) = Settings::load(&dir);
        assert!(!settings.usage_ping);
        let unreadable = unreadable.expect("the user is told");
        assert_eq!(unreadable.in_place, Some(Held { path: path.clone(), newer: true }));
        assert!(unreadable.message.contains("newer version of Komando"), "{}", unreadable.message);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer, "left as it is");
        assert!(kept_beside(&path).is_empty(), "not moved aside: it isn't broken");

        // Not readable at all: the defaults stand in, and it is still left as it is.
        let path = dir.join(Library::FILE);
        let newer = "version = 7\nhosts = \"a new shape\"\n";
        std::fs::write(&path, newer).unwrap();
        let (library, unreadable) = Library::load(&dir);
        assert_eq!(library, Library::default());
        assert_eq!(unreadable.unwrap().in_place, Some(Held { path: path.clone(), newer: true }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn font_weights_are_whole_numbers_from_100_to_900() {
        assert_eq!(parse_font_weight(" 350 "), Some(350));
        assert_eq!(parse_font_weight("100"), Some(100));
        assert_eq!(parse_font_weight("900"), Some(900));
        for text in ["99", "901", "bold", "", "450.5", "-400"] {
            assert_eq!(parse_font_weight(text), None, "{text}");
        }
        let settings: Settings = toml::from_str("font_size = 16.0").unwrap();
        assert_eq!((settings.font_weight, settings.bold_font_weight), (400, 700));
    }

    #[test]
    fn background_blur_becomes_the_mica_window_background() {
        let old: Settings = toml::from_str("background_blur = true\nwindow_background = \"opaque\"").unwrap();
        let old = old.migrated();
        assert_eq!(old.window_background, WindowBackground::Mica);
        let text = toml::to_string_pretty(&old).unwrap();
        assert!(!text.contains("background_blur ="), "{text}");
        assert!(text.contains("window_background = \"mica\""), "{text}");
        // Picked since: the old switch, if still in the file, doesn't override it.
        let picked: Settings = toml::from_str("background_blur = true\nwindow_background = \"transparent\"").unwrap();
        assert_eq!(picked.migrated().window_background, WindowBackground::Transparent);
        let off: Settings = toml::from_str("background_blur = false\nwindow_background = \"opaque\"").unwrap();
        assert_eq!(off.migrated().window_background, WindowBackground::Opaque);
        let unset: Settings = toml::from_str("background_blur = false").unwrap();
        assert_eq!(unset.migrated().window_background, WindowBackground::default());
        let fresh = Settings::default();
        assert_eq!(fresh.window_background, if crate::platform::SUPPORTS_BACKDROP { WindowBackground::Mica } else { WindowBackground::Opaque });
        assert_eq!(fresh.background_blur_intensity, 100);
    }

    #[test]
    fn on_launch_round_trips_and_migrates_restore_tabs() {
        let old: Settings = toml::from_str("restore_tabs = true").unwrap();
        let old = old.migrated();
        assert_eq!(old.on_launch, OnLaunch::RestoreTabs);
        assert!(old.restores_tabs());
        let text = toml::to_string_pretty(&old).unwrap();
        assert!(!text.contains("restore_tabs ="), "{text}");

        // Explicit on_launch wins over a leftover restore_tabs switch.
        let explicit: Settings = toml::from_str("restore_tabs = true\n[on_launch]\nmode = \"shell\"\nshell = \"PowerShell\"\n").unwrap();
        assert_eq!(explicit.migrated().on_launch, OnLaunch::Shell { project: None, shell: "PowerShell".into() });

        for choice in [
            OnLaunch::Nothing,
            OnLaunch::RestoreTabs,
            OnLaunch::Shell { project: None, shell: "PowerShell 7".into() },
            OnLaunch::Shell { project: Some("prod".into()), shell: "bash".into() },
            OnLaunch::Host { project: "prod".into(), host: "web01".into(), protocol: Protocol::Vnc },
            OnLaunch::Host { project: "prod".into(), host: "web01".into(), protocol: Protocol::Rdp },
            OnLaunch::Host { project: "prod".into(), host: "web01".into(), protocol: Protocol::Sftp },
        ] {
            let settings = Settings { on_launch: choice.clone(), ..Settings::default() };
            let encoded = toml::to_string_pretty(&settings).unwrap();
            let decoded: Settings = toml::from_str(&encoded).unwrap();
            assert_eq!(decoded.on_launch, choice, "{encoded}");
        }
    }

    #[test]
    fn pointer_settings_round_trip_flat_and_putty_clipboard_migrates() {
        let old: Settings = toml::from_str("putty_clipboard = true\nconfirm_multiline_paste = false").unwrap();
        let old = old.migrated();
        assert!(old.pointer.putty_style());
        assert!(!old.pointer.confirm_multiline_paste);
        let text = toml::to_string_pretty(&old).unwrap();
        assert!(!text.contains("putty_clipboard"), "{text}");
        assert!(text.contains("right_click = \"paste\""), "{text}");
        let mut settings = Settings::default();
        settings.pointer.link_click = LinkClick::Click;
        settings.pointer.word_separators = " ,".into();
        settings.pointer.right_click = RightClick::CopyOrPaste;
        let dir = std::env::temp_dir().join(format!("komando-pointer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        settings.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir).0, settings);
        std::fs::remove_dir_all(dir).unwrap();
        let fresh: Settings = toml::from_str("").unwrap();
        assert_eq!(fresh.pointer, Pointer::default());
    }

    #[test]
    fn new_desktops_pick_their_quality_and_saved_ones_keep_theirs() {
        let new = Desktop::new(Protocol::Rdp);
        assert_eq!(new.viewer.quality, Quality::Auto);
        let back: Desktop = toml::from_str(&toml::to_string(&new).unwrap()).unwrap();
        assert_eq!(back.viewer.quality, Quality::Auto, "saved as auto");
        // Saved before Auto: without options, or with the quality chosen.
        let untouched: Desktop = toml::from_str("port = 3389").unwrap();
        assert_eq!(untouched.viewer.quality, Quality::High);
        let chosen: Desktop = toml::from_str("port = 3389\n[viewer]\nquality = \"low\"").unwrap();
        assert_eq!(chosen.viewer.quality, Quality::Low);
        // An older Komando can't read auto (ADR 0019).
        const _: () = assert!(Library::VERSION >= 4);
    }

    #[test]
    fn auto_quality_follows_how_far_away_the_desktop_is() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(Quality::Auto.on_link(ms(1)), Quality::High, "LAN");
        assert_eq!(Quality::Auto.on_link(ms(29)), Quality::High);
        assert_eq!(Quality::Auto.on_link(ms(30)), Quality::Medium, "same country over a VPN");
        assert_eq!(Quality::Auto.on_link(ms(149)), Quality::Medium);
        assert_eq!(Quality::Auto.on_link(ms(150)), Quality::Low, "across an ocean, satellite");
        for chosen in [Quality::High, Quality::Medium, Quality::Low] {
            assert_eq!(chosen.on_link(ms(500)), chosen, "a chosen quality stays");
            assert_eq!(chosen.on_link(ms(0)), chosen);
        }
    }

    #[test]
    fn unreadable_settings_are_kept_aside_rather_than_overwritten() {
        let dir = std::env::temp_dir().join(format!("komando-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(Settings::FILE), "font_size = \"huge\"").unwrap();
        let (settings, unreadable) = Settings::load(&dir);
        // Not a first run: no tour, and no ping the user may have switched off.
        assert_eq!(settings, Settings { onboarded: true, usage_ping: false, ..Settings::default() });
        let unreadable = unreadable.expect("the user is told");
        assert_eq!(unreadable.in_place, None);
        assert!(!dir.join(Settings::FILE).exists(), "the next save must not overwrite it");
        let kept: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].file_name().unwrap().to_str().unwrap().starts_with("settings.toml.broken-"), "{kept:?}");
        assert!(unreadable.message.contains(&kept[0].display().to_string()), "{}", unreadable.message);
        assert_eq!(fs::read_to_string(&kept[0]).unwrap(), "font_size = \"huge\"");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locking_right_after_use_becomes_the_shortest_auto_lock() {
        let load = |text: &str| toml::from_str::<Settings>(text).unwrap().migrated();
        assert_eq!(load("stay_unlocked = false\nauto_lock_minutes = 0").auto_lock_minutes, SHORTEST_AUTO_LOCK);
        assert_eq!(load("stay_unlocked = false\nauto_lock_minutes = 480").auto_lock_minutes, SHORTEST_AUTO_LOCK);
        assert_eq!(load("stay_unlocked = false\nauto_lock_minutes = 5").auto_lock_minutes, 5);
        assert_eq!(load("stay_unlocked = true\nauto_lock_minutes = 0").auto_lock_minutes, 0);
        assert_eq!(load("auto_lock_minutes = 60").auto_lock_minutes, 60);
        let saved = toml::to_string(&load("stay_unlocked = false")).unwrap();
        assert!(!saved.contains("stay_unlocked"), "{saved}");
    }

    #[test]
    fn a_deleted_credential_is_named_by_its_uses_and_then_forgotten_everywhere() {
        let mut library = Library::default();
        let mut project = Project::new("Production", "red", "letter");
        project.credential = Some("c1".into());
        project.jump_hosts.push(JumpHost { credential: Some("c1".into()), ..JumpHost::new("bastion") });
        let mut web = Host::new("web01", "10.0.0.5");
        web.credential = Inherited::Own("c1".into());
        web.rdp = Some(Desktop { credential: Some("c1".into()), ..Desktop::new(Protocol::Rdp) });
        let mut db = Host::new("db", "10.0.0.6");
        db.credential = Inherited::Own("c2".into());
        db.jump_hosts.push(JumpHost { credential: Some("c1".into()), ..JumpHost::new("edge") });
        project.hosts = vec![web.id.clone(), db.id.clone()];
        library.projects.push(project);
        library.hosts.extend([web, db]);

        assert_eq!(
            library.credential_uses("c1"),
            ["Production (project)", "bastion (jump host for Production)", "web01", "web01 (RDP)", "edge (jump host for db)"]
        );
        assert!(library.credential_uses("unused").is_empty());

        assert!(library.forget_credential("c1"));
        assert_eq!(library.credential_users("c1"), 0);
        assert_eq!(library.hosts[0].credential, Inherited::Off, "web01 asks rather than using the project's");
        assert_eq!(library.hosts[1].credential, Inherited::Own("c2".into()));
        assert!(!library.forget_credential("c1"));
    }

    #[test]
    fn a_host_offers_its_terminal_and_files_unless_switched_off() {
        let old: Host = toml::from_str("id = 'old'\nname = 'web01'\naddress = 'web01.lan'").unwrap();
        assert_eq!(old.sessions(), vec![Protocol::Ssh, Protocol::Sftp]);
        let mut host = Host::new("backups", "backups.lan");
        host.terminal = false;
        host.opens = Protocol::Sftp;
        let loaded: Host = toml::from_str(&toml::to_string(&host).unwrap()).unwrap();
        assert_eq!(loaded, host);
        assert_eq!(loaded.sessions(), vec![Protocol::Sftp]);
        assert_eq!(loaded.opens_with(), Protocol::Sftp);
    }

    #[test]
    fn ftp_is_off_until_switched_on_and_keeps_its_settings() {
        let mut host = host(None, None, None);
        assert!(!host.offers(Protocol::Ftp));
        assert!(host.ftp_server.tls, "TLS is required unless switched off");
        let text = toml::to_string(&host).unwrap();
        assert!(!text.contains("ftp"), "nothing written while it is the default: {text}");
        host.ftp = true;
        host.ftp_server = FtpServer { port: 2121, user: Some("backup".into()), credential: Some("ftp-secret".into()), tls: false };
        host.terminal = false;
        host.files = false;
        host.opens = Protocol::Ftp;
        let loaded: Host = toml::from_str(&toml::to_string(&host).unwrap()).unwrap();
        assert_eq!(loaded.sessions(), vec![Protocol::Ftp]);
        assert_eq!((loaded.opens_with(), &loaded.ftp_server), (Protocol::Ftp, &host.ftp_server));
        // Switched off, its settings stay for switching it back on.
        host.ftp = false;
        host.terminal = true;
        let loaded: Host = toml::from_str(&toml::to_string(&host).unwrap()).unwrap();
        assert_eq!((loaded.opens_with(), &loaded.ftp_server), (Protocol::Ssh, &host.ftp_server));
    }

    #[test]
    fn a_remote_desktop_is_offered_once_it_is_set_up() {
        let mut host = Host::new("win-build", "10.0.4.21");
        assert!(!host.offers(Protocol::Rdp), "switched on, but without settings");
        host.rdp = Some(Desktop::new(Protocol::Rdp));
        assert_eq!(host.sessions(), vec![Protocol::Ssh, Protocol::Sftp, Protocol::Rdp]);
        host.rdp_enabled = false;
        assert!(!host.offers(Protocol::Rdp), "switched off keeps its settings");
    }

    #[test]
    fn a_host_opens_its_first_session_when_its_default_is_gone() {
        let mut host = Host::new("win-build", "10.0.4.21");
        host.terminal = false;
        host.files = false;
        host.rdp = Some(Desktop::new(Protocol::Rdp));
        host.opens = Protocol::Ssh;
        assert_eq!(host.opens_with(), Protocol::Rdp);
        host.rdp = None;
        assert_eq!(host.opens_with(), Protocol::Ssh, "offering nothing, it falls back to its terminal");
    }

    use super::*;

    fn project(credential: Option<&str>, user: Option<&str>) -> Project {
        Project {
            id: "p1".into(),
            name: "Atlas".into(),
            color: "red".into(),
            icon: "folder".into(),
            default_user: user.map(Into::into),
            credential: credential.map(Into::into),
            jump_hosts: vec![],
            legacy_jump_host: None,
            startup_commands: vec![],
            port_forwards: vec![],
            forward_agent: false,
            hosts: vec!["h1".into()],
            shells: vec![],
            highlight: true,
        }
    }

    fn own(value: Option<&str>) -> Inherited<String> {
        value.map_or(Inherited::Project, |v| Inherited::Own(v.into()))
    }

    fn host(credential: Option<&str>, user: Option<&str>, color: Option<&str>) -> Host {
        Host {
            id: "h1".into(),
            name: "db01".into(),
            address: "10.0.0.5".into(),
            port: 22,
            user: own(user),
            credential: own(credential),
            agent: AgentUse::Any,
            forward_agent: None,
            use_project_jump_hosts: true,
            jump_hosts: vec![],
            legacy_jump_host: Inherited::Project,
            startup_commands: vec![],
            run_project_commands: true,
            port_forwards: vec![],
            use_project_forwards: true,
            color: color.map(Into::into),
            icon: None,
            rdp: None,
            vnc: None,
            rdp_enabled: true,
            vnc_enabled: true,
            terminal: true,
            files: true,
            telnet: false,
            telnet_port: 23,
            ftp: false,
            ftp_server: FtpServer::default(),
            opens: Protocol::Ssh,
            highlight: true,
            clipboard: None,
        }
    }

    #[test]
    fn a_hosts_agent_choice_is_written_only_when_it_isnt_the_default() {
        let mut library = Library { projects: vec![project(None, None)], hosts: vec![host(None, None, None)], ..Default::default() };
        let text = toml::to_string(&library).unwrap();
        assert!(!text.contains("agent"), "{text}");
        library.hosts[0].agent = AgentUse::Key("SHA256:abc".into());
        library.hosts[0].forward_agent = Some(false);
        library.projects[0].forward_agent = true;
        let text = toml::to_string(&library).unwrap();
        assert!(text.contains("agent = \"SHA256:abc\""), "{text}");
        assert!(text.contains("forward_agent = false"), "{text}");
        assert_eq!(toml::from_str::<Library>(&text).unwrap(), library);
        library.hosts[0].agent = AgentUse::Off;
        let text = toml::to_string(&library).unwrap();
        assert!(text.contains("agent = false"), "{text}");
        assert_eq!(toml::from_str::<Library>(&text).unwrap(), library);
        // Komando 0.8 and older read the file too, and skip what they don't know.
        assert!(toml_0_8::from_str::<toml_0_8::Value>(&text).is_ok());
    }

    #[test]
    fn agent_forwarding_comes_from_the_project_unless_the_host_says() {
        let mut project = project(None, None);
        let mut host = host(None, None, None);
        assert!(!resolve(&host, &project).forward_agent, "off unless switched on");
        project.forward_agent = true;
        assert!(resolve(&host, &project).forward_agent);
        host.forward_agent = Some(false);
        assert!(!resolve(&host, &project).forward_agent);
        project.forward_agent = false;
        host.forward_agent = Some(true);
        assert!(resolve(&host, &project).forward_agent);
    }

    /// A Host with only an id and a name, for routing tests.
    fn named(id: &str) -> Host {
        Host { id: id.into(), name: id.into(), address: format!("{id}.lan"), ..host(None, None, None) }
    }

    fn jump(address: &str) -> JumpHost {
        JumpHost::new(address)
    }

    /// The addresses signed in to before the Host, in order.
    fn jump_addresses(lib: &Library, host: &str) -> Vec<String> {
        lib.resolve("p1", host).unwrap().jump_hosts.into_iter().map(|j| j.jump.address).collect()
    }

    /// A Library with one Project "p1" holding the given Hosts.
    fn library(hosts: Vec<Host>) -> Library {
        let mut p = project(None, None);
        p.hosts = hosts.iter().map(|h| h.id.clone()).collect();
        Library { shells: None, projects: vec![p], hosts }
    }

    /// `library` plus an empty second Project "p2" ("Hermes", user "deploy").
    fn two_projects(hosts: Vec<Host>) -> Library {
        let mut lib = library(hosts);
        lib.projects.push(Project { id: "p2".into(), name: "Hermes".into(), hosts: vec![], ..project(None, Some("deploy")) });
        lib
    }

    #[test]
    fn moving_a_host_takes_it_to_the_end_of_the_other_project() {
        let mut lib = two_projects(vec![named("web"), named("db")]);
        lib.projects[1].hosts.push("other".into());
        assert!(lib.move_host("web", "p1", "p2"));
        assert_eq!(lib.projects[0].hosts, ["db"]);
        assert_eq!(lib.projects[1].hosts, ["other", "web"]);
        // It now takes the new Project's defaults.
        assert_eq!(lib.resolve("p2", "web").unwrap().user.as_deref(), Some("deploy"));
    }

    #[test]
    fn moving_a_host_already_in_the_other_project_only_leaves_this_one() {
        let mut lib = two_projects(vec![named("web")]);
        lib.projects[1].hosts.push("web".into());
        assert!(lib.move_host("web", "p1", "p2"));
        assert!(lib.projects[0].hosts.is_empty());
        assert_eq!(lib.projects[1].hosts, ["web"]);
    }

    #[test]
    fn reordering_a_host_moves_it_within_its_project() {
        let mut lib = library(vec![named("a"), named("b"), named("c")]);
        lib.projects[0].hosts = vec!["a".into(), "b".into(), "c".into()];
        assert!(lib.reorder_host("p1", "a", 3));
        assert_eq!(lib.projects[0].hosts, ["b", "c", "a"]);
        assert!(lib.reorder_host("p1", "a", 0));
        assert_eq!(lib.projects[0].hosts, ["a", "b", "c"]);
        assert!(lib.reorder_host("p1", "c", 1));
        assert_eq!(lib.projects[0].hosts, ["a", "c", "b"]);
        assert!(lib.reorder_host("p1", "a", 99), "past the end goes to the bottom");
        assert_eq!(lib.projects[0].hosts, ["c", "b", "a"]);
    }

    #[test]
    fn reordering_a_host_onto_its_own_place_changes_nothing() {
        let mut lib = library(vec![named("a"), named("b")]);
        lib.projects[0].hosts = vec!["a".into(), "b".into()];
        let before = lib.clone();
        assert!(!lib.reorder_host("p1", "a", 0));
        assert!(!lib.reorder_host("p1", "a", 1));
        assert!(!lib.reorder_host("p1", "gone", 0));
        assert!(!lib.reorder_host("nowhere", "a", 2));
        assert_eq!(lib, before);
    }

    #[test]
    fn projects_reorder_as_whole_groups_and_persist() {
        let mut lib = two_projects(vec![named("web"), named("db")]);
        let mut third = project(None, None);
        third.id = "p3".into();
        lib.projects.push(third);
        let original = lib.clone();
        assert!(lib.reorder_project("p1", 3));
        assert_eq!(lib.projects.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p2", "p3", "p1"]);
        assert_eq!(lib.projects[2], original.projects[0]);
        assert_eq!(lib.hosts, original.hosts);
        assert!(lib.reorder_project("p1", 0));
        assert_eq!(lib, original);
        assert!(lib.reorder_project("p1", usize::MAX));
        let dir = std::env::temp_dir().join(format!("komando-project-order-{}", new_id()));
        lib.save(&dir).unwrap();
        assert_eq!(Library::load(&dir), (lib.clone(), None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The files beside `path` whose names start with its own, other than itself.
    fn kept_beside(path: &Path) -> Vec<PathBuf> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut kept: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&format!("{name}.broken-")))
            .collect();
        kept.sort();
        kept
    }

    #[test]
    fn an_unreadable_library_that_cannot_be_moved_is_copied_aside() {
        let dir = std::env::temp_dir().join(format!("komando-library-copy-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(Library::FILE);
        fs::write(&path, "hosts = [oops").unwrap();
        let aside = set_aside(&path, |_, _| Err(std::io::Error::other("held open"))).unwrap();
        assert_eq!(kept_beside(&path), std::slice::from_ref(&aside));
        assert_eq!(fs::read_to_string(&aside).unwrap(), "hosts = [oops");
        assert_eq!(fs::read_to_string(&path).unwrap(), "hosts = [oops");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_kept_aside_is_not_to_be_saved_over() {
        let dir = std::env::temp_dir().join(format!("komando-unreadable-stuck-{}", new_id()));
        // A folder where the file should be: it can't be copied, like a file that can't be read.
        let path = dir.join(Settings::FILE);
        fs::create_dir_all(&path).unwrap();
        let err = anyhow::anyhow!("permission denied");
        let held = |_: &Path, _: &Path| Err(std::io::Error::other("held open"));
        let unreadable = Unreadable::keep_with(&path, &err, "your settings", "settings", held);
        assert_eq!(unreadable.in_place, Some(Held { path: path.clone(), newer: false }));
        assert!(unreadable.message.contains("Changes to settings won't be saved"), "{}", unreadable.message);
        assert!(unreadable.message.contains(&path.display().to_string()), "{}", unreadable.message);
        assert!(kept_beside(&path).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_library_that_cannot_be_moved_or_copied_is_reported() {
        let dir = std::env::temp_dir().join(format!("komando-library-stuck-{}", new_id()));
        // A folder where the file should be: it can't be copied, like a file that can't be read.
        let path = dir.join(Library::FILE);
        fs::create_dir_all(&path).unwrap();
        let err = set_aside(&path, |_, _| Err(std::io::Error::other("held open"))).unwrap_err();
        assert!(format!("{err:#}").contains("held open"), "{err:#}");
        assert!(kept_beside(&path).is_empty(), "no half copy is left behind");
        assert!(path.is_dir());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn project_reorder_ignores_unchanged_and_missing_targets() {
        let mut lib = two_projects(vec![named("web")]);
        let before = lib.clone();
        assert!(!lib.reorder_project("p1", 0));
        assert!(!lib.reorder_project("p1", 1));
        assert!(!lib.reorder_project("p2", 2));
        assert!(!lib.reorder_project("missing", 0));
        assert_eq!(lib, before);
        lib.projects.clear();
        assert!(!lib.reorder_project("p1", 0));
    }

    #[test]
    fn moving_a_host_nowhere_changes_nothing() {
        let mut lib = two_projects(vec![named("web")]);
        let before = lib.clone();
        assert!(!lib.move_host("web", "p1", "p1"));
        assert!(!lib.move_host("web", "p2", "p1"), "not in p2");
        assert!(!lib.move_host("web", "p1", "gone"));
        assert!(!lib.move_host("gone", "p1", "p2"));
        assert_eq!(lib, before);
    }

    #[test]
    fn project_jump_hosts_come_first_then_the_hosts_own() {
        let mut web = named("web");
        web.jump_hosts = vec![jump("inner.lan")];
        let mut lib = library(vec![web]);
        lib.projects[0].jump_hosts = vec![jump("edge.example.com"), jump("bastion.lan")];
        assert_eq!(jump_addresses(&lib, "web"), ["edge.example.com", "bastion.lan", "inner.lan"]);
        let owners: Vec<_> = lib.resolve("p1", "web").unwrap().jump_hosts.into_iter().map(|j| j.owner).collect();
        assert_eq!(
            owners,
            [JumpOwner::Project("p1".into(), 0), JumpOwner::Project("p1".into(), 1), JumpOwner::Host("web".into(), 0)]
        );
    }

    #[test]
    fn a_host_can_switch_the_project_jump_hosts_off() {
        let mut web = named("web");
        web.use_project_jump_hosts = false;
        web.jump_hosts = vec![jump("inner.lan")];
        let mut lib = library(vec![web, named("db")]);
        lib.projects[0].jump_hosts = vec![jump("bastion.lan")];
        assert_eq!(jump_addresses(&lib, "web"), ["inner.lan"]);
        assert_eq!(jump_addresses(&lib, "db"), ["bastion.lan"]);
    }

    /// Regression: the host and project forms refuse a Host whose own forward listens on the
    /// same port, in the same place, as its Project's. Moving a Host between Projects must not
    /// produce that combination either.
    #[test]
    fn moving_a_host_never_gives_it_two_forwards_on_one_port() {
        let mut web = named("web");
        web.port_forwards = vec![PortForward::remote(9000, "localhost", 4000)];
        let mut lib = two_projects(vec![web]);
        lib.projects[1].port_forwards = vec![PortForward::remote(9000, "localhost", 3000)];
        assert!(lib.forward_clash("web", "p2").is_some());
        assert!(!lib.move_host("web", "p1", "p2"), "moved into a clash");
        assert_eq!(lib.projects[0].hosts, ["web"]);
        // The same port on the other side (this computer, not the host) is no clash.
        lib.hosts[0].port_forwards = vec![PortForward::local(9000, "localhost", 4000)];
        assert!(lib.move_host("web", "p1", "p2"));
        // Nor is one the Host doesn't open: it leaves out its Project's forwards.
        lib.hosts[0].port_forwards = vec![PortForward::remote(9000, "localhost", 4000)];
        lib.hosts[0].use_project_forwards = false;
        lib.projects[0].port_forwards = vec![PortForward::remote(9000, "localhost", 3000)];
        assert!(lib.move_host("web", "p2", "p1"));
    }

    /// Found by fuzzing (`fuzz::targets::fuzz_mobaxterm_files`): `toml` 0.8's writer counted
    /// quotes in a row in a `u8`, so a name, address or Startup Command with 256 of them
    /// panicked on save in builds with overflow checks (dev, `ci`, tests). Any import or form
    /// can bring such a string in. Komando now writes with `toml` 1.
    #[test]
    fn names_with_long_runs_of_quotes_save() {
        for quote in ["'", "\"", "\\"] {
            let mut host = named("web");
            host.name = quote.repeat(256);
            host.address = format!("{}\"'\\", quote.repeat(300));
            host.startup_commands = vec![StartupCommand::new(format!("echo {}", quote.repeat(1000)))];
            let lib = library(vec![host]);
            let text = toml::to_string_pretty(&lib).unwrap();
            assert_eq!(toml::from_str::<Library>(&text).unwrap(), lib);
            assert_eq!(toml_0_8::from_str::<Library>(&text).unwrap(), lib, "older Komando can't read it");
        }
    }

    /// Files written now open in Komando 0.8 and older, which read them with `toml` 0.8 (TOML
    /// 1.0): `toml` 1 follows TOML 1.1, whose new syntax those can't read.
    #[test]
    fn saved_files_open_in_older_versions() {
        let mut web = named("web");
        web.address = "fe80::1%eth0".into();
        web.user = Inherited::Own("ops\u{e9}".into());
        web.port_forwards = vec![PortForward::socks(1080), PortForward { open_to_network: true, ..PortForward::remote(9000, "::1", 3000) }];
        web.startup_commands = vec![StartupCommand::new("printf 'a\tb\u{1b}[31m\u{7f}\\n' \"$HOME\"")];
        web.jump_hosts = vec![JumpHost { user: Some("j".into()), ..JumpHost::new("bastion.lan") }];
        let mut lib = two_projects(vec![web, named("db")]);
        lib.projects[0].default_user = Some("multi\nline".into());
        lib.shells = Some(vec![LocalShell { name: "bash \"login\"".into(), program: "C:\\x\\bash.exe".into(), args: vec!["-l".into(), String::new()], icon: None, hidden: true }]);
        let text = toml::to_string_pretty(&lib).unwrap();
        assert_eq!(toml_0_8::from_str::<Library>(&text).unwrap(), lib, "{text}");
        let settings = Settings { font_family: "Cascadia \"Code\"".into(), ..Settings::default() };
        let text = toml::to_string_pretty(&settings).unwrap();
        assert_eq!(toml_0_8::from_str::<Settings>(&text).unwrap(), settings, "{text}");
        let tabs = OpenTabs { tabs: vec![SavedTab::Shell { project: None, shell: "pwsh".into() }], active: Some(0), ..OpenTabs::default() };
        assert_eq!(toml_0_8::from_str::<OpenTabs>(&toml::to_string_pretty(&tabs).unwrap()).unwrap(), tabs);
    }

    #[test]
    fn port_forwards_open_the_projects_first_unless_a_host_leaves_them_out() {
        let mut web = named("web");
        web.port_forwards = vec![PortForward::socks(1080)];
        let mut db = named("db");
        db.use_project_forwards = false;
        db.port_forwards = vec![PortForward::local(5432, "localhost", 5432)];
        let mut lib = library(vec![web, db]);
        lib.projects[0].port_forwards = vec![PortForward::local(8080, "intranet.lan", 80)];
        let forwards = |host: &str| lib.resolve("p1", host).unwrap().port_forwards;
        assert_eq!(forwards("web"), [PortForward::local(8080, "intranet.lan", 80), PortForward::socks(1080)]);
        assert_eq!(forwards("db"), [PortForward::local(5432, "localhost", 5432)]);
    }

    #[test]
    fn port_forwards_round_trip_and_leave_defaults_out() {
        let mut web = named("web");
        web.port_forwards = vec![
            PortForward::local(5432, "db.internal", 5432),
            PortForward { open_to_network: true, ..PortForward::remote(8080, "localhost", 3000) },
            PortForward::socks(1080),
        ];
        web.use_project_forwards = false;
        let lib = library(vec![web]);
        let text = toml::to_string(&lib).unwrap();
        assert!(text.contains("use_project_forwards = false"), "{text}");
        let socks = text.split("[[hosts.port_forwards]]").nth(3).unwrap();
        assert!(!socks.contains("to_host") && !socks.contains("to_port") && !socks.contains("open_to_network"), "{socks}");
        let back: Library = toml::from_str(&text).unwrap();
        assert_eq!(back, lib);
        // Files from before Port Forwards read as a Host without any that takes the Project's.
        let old: Library = toml::from_str("[[hosts]]\nid = \"h\"\nname = \"h\"\naddress = \"h.lan\"\n").unwrap();
        assert!(old.hosts[0].port_forwards.is_empty() && old.hosts[0].use_project_forwards);
    }

    #[test]
    fn a_saved_jump_host_can_be_changed_where_it_is_saved() {
        let mut web = named("web");
        web.jump_hosts = vec![jump("inner.lan")];
        let mut lib = library(vec![web]);
        lib.projects[0].jump_hosts = vec![jump("bastion.lan")];
        lib.jump_host_mut(&JumpOwner::Project("p1".into(), 0)).unwrap().user = Some("ops".into());
        lib.jump_host_mut(&JumpOwner::Host("web".into(), 0)).unwrap().credential = Some("c1".into());
        assert!(lib.jump_host_mut(&JumpOwner::Host("web".into(), 1)).is_none());
        let jumps = lib.resolve("p1", "web").unwrap().jump_hosts;
        assert_eq!(jumps[0].jump.user.as_deref(), Some("ops"));
        assert_eq!(jumps[1].jump.credential.as_deref(), Some("c1"));
        assert_eq!(lib.credential_users("c1"), 1);
    }

    /// A Library as Komando 0.3.4 wrote it, with Jump Hosts saved as Hosts, after loading.
    fn converted(text: &str) -> Library {
        let mut lib: Library = toml::from_str(text).unwrap();
        lib.convert_legacy_jump_hosts();
        lib
    }

    const LEGACY: &str = r#"
        [[projects]]
        id = "p1"
        name = "Atlas"
        color = "red"
        default_user = "deploy"
        credential = "atlas-key"
        jump_host = "bastion"
        hosts = ["web", "db", "bastion", "direct", "deep"]

        [[projects]]
        id = "p2"
        name = "Infra"
        color = "green"
        default_user = "ops"
        hosts = ["edge", "inner"]

        [[hosts]]
        id = "web"
        name = "web"
        address = "web.lan"

        [[hosts]]
        id = "db"
        name = "db"
        address = "db.lan"

        [[hosts]]
        id = "bastion"
        name = "bastion"
        address = "bastion.example.com"
        port = 2222
        credential = "bastion-pw"

        [[hosts]]
        id = "direct"
        name = "direct"
        address = "direct.lan"
        jump_host = false

        [[hosts]]
        id = "deep"
        name = "deep"
        address = "deep.lan"
        jump_host = "inner"

        [[hosts]]
        id = "edge"
        name = "edge"
        address = "edge.example.com"
        user = "root"

        [[hosts]]
        id = "inner"
        name = "inner"
        address = "inner.lan"
        jump_host = "edge"
    "#;

    #[test]
    fn saved_host_jump_hosts_become_typed_in_ones() {
        let lib = converted(LEGACY);
        let bastion = JumpHost { address: "bastion.example.com".into(), port: 2222, user: Some("deploy".into()), credential: Some("bastion-pw".into()) };
        assert_eq!(lib.projects[0].jump_hosts, [bastion]);
        // Hosts that took the Project's still do; the Project's Jump Host itself connects directly.
        assert_eq!(jump_addresses(&lib, "web"), ["bastion.example.com"]);
        assert!(lib.host("db").unwrap().use_project_jump_hosts);
        assert!(jump_addresses(&lib, "bastion").is_empty());
        assert!(jump_addresses(&lib, "direct").is_empty());
        // A chain through another Project: each takes that Project's settings.
        let deep = lib.host("deep").unwrap();
        assert!(!deep.use_project_jump_hosts);
        let edge = JumpHost { address: "edge.example.com".into(), port: 22, user: Some("root".into()), credential: None };
        let inner = JumpHost { address: "inner.lan".into(), port: 22, user: Some("ops".into()), credential: None };
        assert_eq!(deep.jump_hosts, [edge.clone(), inner]);
        assert_eq!(lib.host("inner").unwrap().jump_hosts, [edge]);
        // The Hosts stay.
        assert_eq!(lib.hosts.len(), 7);
    }

    #[test]
    fn converted_libraries_save_without_the_old_keys() {
        let lib = converted(LEGACY);
        let text = toml::to_string_pretty(&lib).unwrap();
        assert!(!text.contains("jump_host ="), "{text}");
        assert_eq!(converted(&text), lib, "converting again changes nothing");
    }

    #[test]
    fn a_legacy_jump_host_cycle_or_missing_host_ends_the_chain() {
        let text = r#"
            [[projects]]
            id = "p1"
            name = "Atlas"
            color = "red"
            hosts = ["a", "b", "c"]

            [[hosts]]
            id = "a"
            name = "a"
            address = "a.lan"
            jump_host = "b"

            [[hosts]]
            id = "b"
            name = "b"
            address = "b.lan"
            jump_host = "a"

            [[hosts]]
            id = "c"
            name = "c"
            address = "c.lan"
            jump_host = "gone"
        "#;
        let lib = converted(text);
        assert_eq!(jump_addresses(&lib, "a"), ["a.lan", "b.lan"]);
        assert!(jump_addresses(&lib, "c").is_empty());
    }

    #[test]
    fn startup_commands_run_project_first_unless_skipped() {
        let mut web = named("web");
        web.startup_commands = vec!["tail -f app.log".into()];
        let mut lib = library(vec![web]);
        lib.projects[0].startup_commands = vec!["cd /srv/atlas".into()];
        assert_eq!(lib.resolve("p1", "web").unwrap().startup_commands, ["cd /srv/atlas", "tail -f app.log"]);
        lib.hosts[0].run_project_commands = false;
        assert_eq!(lib.resolve("p1", "web").unwrap().startup_commands, ["tail -f app.log"]);
    }

    #[test]
    fn startup_commands_that_wait_round_trip_and_plain_ones_stay_plain() {
        let mut web = named("web");
        web.startup_commands = vec!["sudo -i".into(), StartupCommand::after("# ", "cd /srv")];
        let mut lib = library(vec![web]);
        lib.projects[0].startup_commands = vec![StartupCommand::after("$ ", "uptime")];
        let text = toml::to_string_pretty(&lib).unwrap();
        assert!(text.contains("\"sudo -i\""), "{text}");
        let back: Library = toml::from_str(&text).unwrap();
        assert_eq!(back, lib);

        // Files from before waiting existed.
        let old: Library = toml::from_str("[[hosts]]
id = \"a\"
name = \"a\"
address = \"a\"
startup_commands = [\"uptime\"]
").unwrap();
        assert_eq!(old.hosts[0].startup_commands, ["uptime"]);
    }

    #[test]
    fn a_wait_for_a_password_question_is_a_saved_password() {
        assert!(StartupCommand::after("[sudo] Password for ana:", "hunter2").answers_password());
        assert!(StartupCommand::after("Enter passphrase", "x").answers_password());
        assert!(StartupCommand::after("[sudo] Contraseña para ana:", "hunter2").answers_password());
        assert!(StartupCommand::after("[sudo] пароль для ana:", "hunter2").answers_password());
        assert!(StartupCommand::after("[sudo: authenticate] Password:", "hunter2").answers_password());
        assert!(!StartupCommand::after("# ", "cd /srv").answers_password());
        assert!(StartupCommand::after("[sudo] wachtwoord voor ana:", "hunter2").answers_password());
        assert!(StartupCommand::after("Enter PIN", "1234").answers_password());
        assert!(!StartupCommand::after("Spinning up", "ls").answers_password());
        assert!(!StartupCommand::new("passwd").answers_password());
    }

    #[test]
    fn switched_off_sign_in_ignores_the_project_credential() {
        let mut h = host(None, None, None);
        h.credential = Inherited::Off;
        h.user = Inherited::Off;
        let r = resolve(&h, &project(Some("shared"), Some("root")));
        assert_eq!((r.credential, r.credential_source), (None, CredentialSource::Off));
        assert_eq!(r.user, None);
    }

    #[test]
    fn duplicating_a_host_copies_it_below_the_original_in_that_project() {
        let mut web = named("web");
        web.jump_hosts = vec![jump("bastion.lan")];
        web.credential = Inherited::Own("web-key".into());
        web.startup_commands = vec!["uptime".into()];
        let mut lib = library(vec![web, named("db"), named("bastion")]);

        let id = lib.duplicate_host("p1", "web").unwrap();
        let copy = lib.host(&id).unwrap();
        assert_ne!(id, "web");
        assert_eq!(copy.name, "web (copy)");
        assert_eq!(copy.address, "web.lan");
        assert_eq!(copy.credential, Inherited::Own("web-key".into()));
        assert_eq!(copy.jump_hosts, [jump("bastion.lan")]);
        assert_eq!(copy.startup_commands, ["uptime"]);
        assert_eq!(lib.projects[0].hosts, ["web", id.as_str(), "db", "bastion"]);

        let again = lib.duplicate_host("p1", "web").unwrap();
        assert_eq!(lib.host(&again).unwrap().name, "web (copy 2)");
        assert!(lib.duplicate_host("p1", "missing").is_none());
        assert!(lib.duplicate_host("nope", "web").is_none());
    }

    /// Hosts in one Project, in both, in none or twice in one, and Projects naming Hosts that are
    /// gone, as a hand-edited file can: each lookup gives what going through the Library does.
    #[test]
    fn indexed_library_lookups_match_a_scan() {
        let mut lib = Library::default();
        for i in 0..60 {
            let mut host = named(&format!("h{i}"));
            host.name = format!("host {}", i % 40);
            if i % 3 > 0 {
                host.credential = Inherited::Own(format!("c{}", i % 7));
            }
            if i % 5 == 0 {
                host.jump_hosts = vec![JumpHost { credential: Some(format!("c{}", i % 4)), ..jump("edge") }; 2];
            }
            lib.hosts.push(host);
        }
        // A second Host with an id taken already: the first one counts.
        lib.hosts.push(Host { name: "second h3".into(), ..named("h3") });
        // The first has enough Hosts for `hosts_of` to look them up through an index.
        let projects = [(0..45).chain([3, 99]).collect::<Vec<_>>(), (20..50).rev().collect(), vec![3, 3, 99, 41], vec![]];
        for (p, ids) in projects.into_iter().enumerate() {
            let mut project = project(Some("c1"), None);
            (project.id, project.name) = (format!("p{p}"), format!("Project {p}"));
            project.hosts = ids.iter().map(|i| format!("h{i}")).collect();
            lib.projects.push(project);
        }
        let all_uses = lib.all_credential_uses();
        for credential in (0..9).map(|c| format!("c{c}")) {
            let mut expected: Vec<String> = vec![];
            let refs = lib.projects.iter().flat_map(Project::credential_refs).chain(lib.hosts.iter().flat_map(Host::credential_refs));
            for (_, at) in refs.filter(|(c, _)| **c == credential) {
                let text = match at {
                    CredentialRef::Project(name) => format!("{name} (project)"),
                    CredentialRef::Host(name) => name.to_string(),
                    CredentialRef::Desktop(name, protocol) => format!("{name} ({protocol})"),
                    CredentialRef::Jump(jump, name) => format!("{} (jump host for {name})", jump.label()),
                };
                if !expected.contains(&text) {
                    expected.push(text);
                }
            }
            assert_eq!(all_uses.get(credential.as_str()).cloned().unwrap_or_default(), expected);
            assert_eq!(lib.credential_uses(&credential), expected);
        }
        for (project, by_project) in lib.credentials_by_project() {
            let scanned: Vec<&Host> = project.hosts.iter().filter_map(|id| lib.host(id)).collect();
            assert_eq!(lib.hosts_of(project).collect::<Vec<_>>(), scanned);
            let mut credentials: Vec<&CredentialId> = vec![];
            for (id, _) in project.credential_refs().chain(scanned.iter().flat_map(|h| h.credential_refs())) {
                if !credentials.contains(&id) {
                    credentials.push(id);
                }
            }
            assert_eq!(by_project, credentials);

            let mut expected = lib.clone();
            expected.projects.retain(|p| p.id != project.id);
            let mut only_here = 0;
            for id in &project.hosts {
                if !expected.projects.iter().any(|p| p.hosts.contains(id)) {
                    only_here += 1;
                    expected.remove_host(id);
                }
            }
            assert_eq!(lib.hosts_only_in(project), only_here);
            let mut removed = lib.clone();
            removed.remove_project(&project.id);
            assert_eq!(removed, expected);
        }
    }

    #[test]
    fn removing_a_project_removes_hosts_that_are_in_no_other_project() {
        let mut lib = library(vec![named("web"), named("shared")]);
        let mut other = project(None, None);
        other.id = "p2".into();
        other.hosts = vec!["shared".into()];
        lib.projects.push(other);
        lib.remove_project("p1");
        assert!(lib.host("web").is_none());
        assert!(lib.host("shared").is_some());
    }

    #[test]
    fn host_settings_win_over_project() {
        let r = resolve(&host(Some("own"), Some("admin"), Some("blue")), &project(Some("shared"), Some("root")));
        assert_eq!(r.credential.as_deref(), Some("own"));
        assert_eq!(r.credential_source, CredentialSource::Host);
        assert_eq!(r.user.as_deref(), Some("admin"));
        assert_eq!(r.color, "blue");
    }

    #[test]
    fn unset_host_settings_come_from_the_opening_project() {
        let r = resolve(&host(None, None, None), &project(Some("shared"), Some("root")));
        assert_eq!(r.credential.as_deref(), Some("shared"));
        assert_eq!(r.credential_source, CredentialSource::Project);
        assert_eq!(r.user.as_deref(), Some("root"));
        assert_eq!(r.color, "red");
    }

    #[test]
    fn a_saved_credential_anywhere_on_the_way_needs_the_vault() {
        assert!(resolve(&host(Some("own"), None, None), &project(None, None)).signs_in_with_vault());
        assert!(resolve(&host(None, None, None), &project(Some("shared"), None)).signs_in_with_vault());

        let mut h = host(None, None, None);
        h.jump_hosts = vec![jump("bastion.lan")];
        assert!(!resolve(&h, &project(None, None)).signs_in_with_vault(), "jump host asks for its password");
        h.jump_hosts[0].credential = Some("bastion-key".into());
        assert!(resolve(&h, &project(None, None)).signs_in_with_vault());

        // A Project's Jump Host counts too, unless the Host switches them off.
        let mut p = project(None, None);
        p.jump_hosts = vec![JumpHost { credential: Some("gate".into()), ..jump("gate.lan") }];
        let mut h = host(None, None, None);
        assert!(resolve(&h, &p).signs_in_with_vault());
        h.use_project_jump_hosts = false;
        assert!(!resolve(&h, &p).signs_in_with_vault());
    }

    #[test]
    fn standalone_shells_default_to_detected_ones() {
        let lib = Library::default();
        assert_eq!(lib.standalone_shells(), default_shells());
        let custom = vec![LocalShell { name: "WSL".into(), program: "wsl.exe".into(), ..LocalShell::default() }];
        let lib = Library { shells: Some(custom.clone()), ..Library::default() };
        assert_eq!(lib.standalone_shells(), custom);
        // An explicit empty list means "no standalone shells", not "the defaults".
        let lib = Library { shells: Some(vec![]), ..Library::default() };
        assert!(lib.standalone_shells().is_empty());
    }

    #[test]
    fn restoring_detected_shells_keeps_your_own() {
        let mut lib = Library::default();
        let detected = default_shells();
        let first = detected[0].name.clone();
        lib.standalone_shells_mut().retain(|s| s.name != first);
        lib.standalone_shells_mut().push(LocalShell { name: "WSL".into(), program: "wsl.exe".into(), ..LocalShell::default() });
        if let Some(other) = lib.standalone_shells_mut().first_mut() {
            other.hidden = true;
        }
        lib.restore_detected_shells();
        let shells = lib.standalone_shells();
        assert!(shells.iter().any(|s| s.name == "WSL"));
        for d in &detected {
            assert!(shells.iter().any(|s| s.name == d.name && !s.hidden), "{} is back and shown", d.name);
        }
    }

    #[test]
    fn arguments_split_and_join_with_quotes() {
        assert_eq!(split_args(r#"-NoLogo  -d "Ubuntu 22.04" x"#), ["-NoLogo", "-d", "Ubuntu 22.04", "x"]);
        assert_eq!(split_args("  "), Vec::<String>::new());
        assert_eq!(split_args(r#"a "" b"#), ["a", "", "b"]);
        let shell = LocalShell { args: split_args(r#"-d "Ubuntu 22.04""#), ..LocalShell::default() };
        assert_eq!(shell.args_line(), r#"-d "Ubuntu 22.04""#);
        assert_eq!(split_args(&shell.args_line()), shell.args);
    }

    #[test]
    fn older_library_files_still_load() {
        // A Host as Komando 0.1.15 wrote it: plain values mean "the Host's own".
        let text = r#"
            [[hosts]]
            id = "h1"
            name = "db01"
            address = "10.0.0.5"
            user = "admin"
            credential = "c1"

            [[hosts]]
            id = "h2"
            name = "db02"
            address = "10.0.0.6"
        "#;
        let lib: Library = toml::from_str(text).unwrap();
        assert_eq!(lib.hosts[0].user, Inherited::Own("admin".into()));
        assert_eq!(lib.hosts[0].credential, Inherited::Own("c1".into()));
        assert_eq!(lib.hosts[1].user, Inherited::Project);
        assert!(lib.hosts[1].use_project_jump_hosts);
        assert!(lib.hosts[1].run_project_commands);
    }

    #[test]
    fn switched_off_settings_are_written_as_false() {
        let mut h = host(None, None, None);
        h.user = Inherited::Off;
        h.credential = Inherited::Own("c1".into());
        let text = toml::to_string(&h).unwrap();
        assert!(text.contains("user = false"), "{text}");
        assert!(text.contains("credential = \"c1\""), "{text}");
        assert!(!text.contains("jump"), "defaults are left out: {text}");
        assert_eq!(toml::from_str::<Host>(&text).unwrap(), h);
    }
    #[test]
    #[ignore]
    fn stress_project_host_resolution() {
        for projects in [10, 100, 500] {
            let mut library = Library::default();
            for pi in 0..projects {
                let mut project = Project::new(format!("Project {pi}"), "blue", "server");
                for hi in 0..20 {
                    let host = Host::new(format!("p{pi}-host{hi}"), "127.0.0.1");
                    project.hosts.push(host.id.clone());
                    library.hosts.push(host);
                }
                library.projects.push(project);
            }
            for indexed in [false, true] {
                let start = std::time::Instant::now();
                for _ in 0..30 {
                    let resolved: usize = if indexed {
                        let index = library.host_indices();
                        library.projects.iter().map(|p| p.hosts.iter().filter_map(|id| index.get(id.as_str())).count()).sum()
                    } else {
                        library.projects.iter().map(|p| library.hosts_of(p).count()).sum()
                    };
                    assert_eq!(std::hint::black_box(resolved), projects * 20);
                }
                eprintln!("project resolution {projects} projects / {} hosts indexed={indexed}: {:?}/frame", projects * 20, start.elapsed() / 30);
            }
        }
    }

    #[test]
    fn indexed_hosts_match_ordered_lookup_after_edits() {
        let mut library = Library::default();
        let first = Host::new("first", "localhost");
        let second = Host::new("second", "localhost");
        let mut duplicate = first.clone();
        duplicate.name = "duplicate".into();
        let mut project = Project::new("shared", "blue", "server");
        project.hosts = vec![second.id.clone(), "missing".into(), first.id.clone(), second.id.clone()];
        library.hosts = vec![first, second, duplicate];
        for _ in 0..2 {
            let index = library.host_indices();
            let indexed: Vec<_> = project.hosts.iter().filter_map(|id| index.get(id.as_str())).map(|i| &library.hosts[*i]).collect();
            assert_eq!(indexed, library.hosts_of(&project).collect::<Vec<_>>());
            library.hosts.remove(0);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shell_falls_back_when_shell_is_unusable() {
        use std::ffi::OsString;
        let usual = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" };
        let fallback = if Path::new(usual).is_file() { usual } else { "/bin/sh" };
        assert_eq!(unix_shell(Some(OsString::from("/bin/sh"))), "/bin/sh");
        for unusable in [None, Some(""), Some("/nonexistent/komando-shell"), Some("zsh")] {
            assert_eq!(unix_shell(unusable.map(OsString::from)), fallback);
        }
    }
}
