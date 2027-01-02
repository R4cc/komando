//! Reading SSH and Telnet profiles from Tabby (tabby.sh).
//!
//! Tabby keeps everything in one YAML file, `config.yaml`, in `%APPDATA%\tabby` (a portable
//! Tabby keeps it in the `data` folder next to Tabby.exe). Profiles are listed under
//! `profiles`, each with a `type` (`ssh`, `local`, `serial`, …), a `group` (a group's id)
//! and its own `options`. Groups are listed under `groups` and can sit in another group
//! (`parentGroupId`). A setting a profile leaves out comes from its group's `defaults.ssh`,
//! then from `profileDefaults.ssh`, then from Tabby's built-in defaults, merged in that order
//! (lists are replaced, not joined). With "Encrypt config file" on, Tabby stores the whole
//! configuration encrypted under `vault`; it can't be read without Tabby's vault passphrase.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value, json};

use super::{Found, FoundGroup, FoundHost, LeftOut, key_file_name, tallied, tally};
use crate::model::{ForwardKind, PortForward, Protocol, StartupCommand};

/// Why a configuration can't be read: Tabby's "Encrypt config file" is on. The import page
/// tells it apart from other errors (`anyhow::Error::is::<Encrypted>`) to show how to fix it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encrypted;

impl std::fmt::Display for Encrypted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "This Tabby configuration is encrypted with Tabby's vault. In Tabby, open Settings → Vault, \
             switch off \"Encrypt config file\", then import again. You can switch it back on afterwards.",
        )
    }
}

impl std::error::Error for Encrypted {}

/// The file name Tabby keeps its configuration in.
pub const CONFIG_FILE: &str = "config.yaml";

/// How much a file's profiles may come to once the defaults are merged into each, as `weight`
/// counts it. A file within the size limit could otherwise come to more than memory holds:
/// thousands of profiles, each with thousands of forwarded ports from the defaults. 2000 profiles
/// with 200 settings of their group's each come to less than a tenth of it.
const MAX_MERGED: usize = 5_000_000;

/// The project name for profiles that are in no group (Tabby lists them as "Ungrouped").
pub const UNGROUPED: &str = "Tabby";

/// Where Tabby keeps its configuration on this PC, most likely first.
pub fn config_candidates() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(dir) = std::env::var_os("TABBY_CONFIG_DIRECTORY") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(config) = dirs::config_dir() {
        dirs.push(config.join("tabby"));
        // Tabby's name before 2021; Tabby itself copies it over when it is newer.
        dirs.push(config.join("terminus"));
    }
    if let Some(home) = dirs::home_dir() {
        // Installed with Scoop: the portable data folder is kept here.
        dirs.push(home.join("scoop").join("persist").join("tabby").join("data"));
    }
    dirs.into_iter().map(|dir| dir.join(CONFIG_FILE)).collect()
}

/// Tabby's configuration on this PC, if it is in one of the usual places.
pub fn find_config() -> Option<PathBuf> {
    config_candidates().into_iter().find(|path| path.is_file())
}

/// The configuration file a picked path means: the file itself, or `config.yaml` in a picked
/// folder (or in its `data` folder, for a portable Tabby's install folder).
pub fn config_in(path: &Path) -> Result<PathBuf> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    for candidate in [path.join(CONFIG_FILE), path.join("data").join(CONFIG_FILE)] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!("There is no {CONFIG_FILE} in {}.", path.display())
}

/// Read Tabby's configuration (capped at 16 MiB). `is_icon` tells whether a Lucide icon of that name exists.
pub fn read(path: &Path, is_icon: &dyn Fn(&str) -> bool) -> Result<Found> {
    let text = crate::text::read_string_bounded(path, 16 * 1024 * 1024)
        .with_context(|| format!("Couldn't read {}", path.display()))?;
    parse(&text, is_icon)
}

/// Tabby's built-in settings for SSH profiles (`SSHProfilesService.configDefaults` and
/// `ProfilesService.profileDefaults`), for the settings checked here. A value equal to these
/// was not set by the user.
fn builtin_defaults() -> Value {
    json!({
        "options": {
            "port": 22,
            "user": "root",
            "auth": null,
            "privateKeys": [],
            "keepaliveInterval": 5000,
            "keepaliveCountMax": 10,
            "x11": false,
            "jumpHost": null,
            "agentForward": false,
            "proxyCommand": null,
            "forwardedPorts": [],
            "scripts": [],
            "socksProxyHost": null,
            "socksProxyPort": null,
            "httpProxyHost": null,
            "httpProxyPort": null,
            "input": { "backspace": "backspace" },
            "cwd": null,
            "term": "xterm-256color",
        },
        "behaviorOnSessionEnd": "auto",
    })
}

pub fn parse(text: &str, is_icon: &dyn Fn(&str) -> bool) -> Result<Found> {
    let config: Value = serde_saphyr::from_str(text).map_err(|err| anyhow::anyhow!("This isn't a Tabby configuration file: {err}"))?;
    let Some(config) = config.as_object() else { bail!("This isn't a Tabby configuration file.") };
    if config.get("encrypted").and_then(Value::as_bool) == Some(true) {
        return Err(Encrypted.into());
    }
    if !config.contains_key("profiles") && !config.contains_key("version") {
        bail!("This isn't a Tabby configuration file: it lists no profiles.");
    }
    let profiles: Vec<&Map<String, Value>> = list(config.get("profiles")).filter_map(Value::as_object).collect();
    let groups: Vec<&Map<String, Value>> = list(config.get("groups")).filter_map(Value::as_object).collect();
    let global = config.get("profileDefaults").and_then(|d| d.get("ssh")).cloned().unwrap_or(Value::Null);
    let group_defaults = |g: &&Map<String, Value>| g.get("defaults").and_then(|d| d.get("ssh")).map_or(0, weight);
    let inherited = weight(&global) + groups.iter().map(group_defaults).max().unwrap_or(0);
    if inherited.saturating_mul(profiles.len() + groups.len()) > MAX_MERGED {
        bail!("This Tabby configuration is too large.");
    }
    let builtin = builtin_defaults();
    let global_user = set_value(&global, &builtin, &["options", "user"]).and_then(|v| text_of(Some(v))).map(str::to_string);

    // Every group with its name path, parents before children, in the file's order.
    let ordered = group_order(&groups);
    let mut found_groups: Vec<(String, FoundGroup)> = ordered
        .iter()
        .map(|(id, name)| {
            let group = groups.iter().find(|g| text_of(g.get("id")) == Some(id.as_str()));
            let defaults = group.and_then(|g| g.get("defaults")).and_then(|d| d.get("ssh")).cloned().unwrap_or(Value::Null);
            let user_layers = merge(global.clone(), defaults);
            let default_user = set_value(&user_layers, &builtin, &["options", "user"]).and_then(|v| text_of(Some(v))).map(str::to_string);
            let icon = group.and_then(|g| text_of(g.get("icon"))).and_then(|i| lucide_icon(i, is_icon));
            (id.clone(), FoundGroup { name: name.clone(), icon, default_user, ..Default::default() })
        })
        .collect();

    let mut other_types: Vec<(String, usize)> = vec![];
    let mut notes = vec![];
    for profile in &profiles {
        if flag(profile.get("isBuiltin")) || flag(profile.get("isTemplate")) {
            continue;
        }
        let kind = text_of(profile.get("type")).unwrap_or("");
        if kind != "ssh" && kind != "telnet" {
            tally(&mut other_types, kind_label(kind));
            continue;
        }
        let group_id = text_of(profile.get("group")).map(str::trim).unwrap_or("");
        if kind == "telnet" {
            match telnet_profile(profile, is_icon) {
                Some(host) => add_to_group(&mut found_groups, group_id, host, &global_user),
                None => notes.push(format!("\"{}\" has no host name in Tabby and is left out.", profile_name(profile).unwrap_or("A profile"))),
            }
            continue;
        }
        let group = groups.iter().find(|g| text_of(g.get("id")) == Some(group_id));
        let group_defaults = group.and_then(|g| g.get("defaults")).and_then(|d| d.get("ssh")).cloned().unwrap_or(Value::Null);
        // What the user set, from the widest to the narrowest; then with Tabby's defaults under it.
        let user_layers = merge(merge(global.clone(), group_defaults), Value::Object((*profile).clone()));
        let effective = merge(builtin.clone(), user_layers.clone());
        let options = effective.get("options");

        let address = options.and_then(|o| text_of(o.get("host"))).map(str::trim).unwrap_or("").to_string();
        let port = options.and_then(|o| number(o.get("port"))).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).unwrap_or(22);
        let user = options.and_then(|o| text_of(o.get("user"))).map(str::trim).filter(|u| !u.is_empty()).map(str::to_string);
        let name = profile_name(profile).map(str::to_string);
        if address.is_empty() {
            notes.push(format!("\"{}\" has no host name in Tabby and is left out.", name.as_deref().unwrap_or("A profile")));
            continue;
        }
        let name = name.unwrap_or_else(|| {
            let user = user.as_deref().map(|u| format!("{u}@")).unwrap_or_default();
            if port == 22 { format!("{user}{address}") } else { format!("{user}{address}:{port}") }
        });
        let mut left = left_out(&user_layers, &builtin, &profiles);
        let (port_forwards, forwards_left) = forwarded_ports(options);
        left.extend(forwards_left);
        let startup_commands = match login_script(&user_layers, &builtin) {
            Ok(commands) => commands,
            Err(not_imported) => {
                // Listed where the login script used to be, after the Jump Host.
                let at = left.iter().position(|l| l.setting != "Jump host").unwrap_or(left.len());
                left.insert(at, not_imported);
                None
            }
        };
        let host = FoundHost {
            name,
            address,
            port,
            user,
            icon: text_of(profile.get("icon")).and_then(|i| lucide_icon(i, is_icon)),
            startup_commands,
            port_forwards: Some(port_forwards),
            forward_agent: options.and_then(|o| o.get("agentForward")).and_then(|v| v.as_bool()),
            left_out: left,
            ..Default::default()
        };
        add_to_group(&mut found_groups, group_id, host, &global_user);
    }
    // Profiles in no group come last, as in Tabby.
    if let Some(i) = found_groups.iter().position(|(id, _)| id.is_empty()) {
        let ungrouped = found_groups.remove(i);
        found_groups.push(ungrouped);
    }
    if let Some(staying) = tallied(&other_types, "profile stays", "profiles stay") {
        notes.insert(0, format!("Komando imports SSH and Telnet profiles only: {staying} in Tabby."));
    }
    Ok(Found {
        groups: found_groups.into_iter().map(|(_, g)| g).filter(|g| !g.hosts.is_empty()).collect(),
        notes,
    })
}

/// A profile's name, if it has one.
fn profile_name(profile: &Map<String, Value>) -> Option<&str> {
    text_of(profile.get("name")).map(str::trim).filter(|n| !n.is_empty())
}

/// Put `host` in its Tabby group. A group id Tabby doesn't know is shown by Tabby as a group
/// of that name (files from before groups had ids name them that way).
fn add_to_group(found_groups: &mut Vec<(String, FoundGroup)>, group_id: &str, host: FoundHost, global_user: &Option<String>) {
    let key = if group_id.is_empty() { String::new() } else { group_id.to_string() };
    match found_groups.iter_mut().find(|(id, _)| *id == key) {
        Some((_, group)) => group.hosts.push(host),
        None => {
            let name = if key.is_empty() { UNGROUPED.to_string() } else { key.clone() };
            found_groups.push((key, FoundGroup { name, default_user: global_user.clone(), hosts: vec![host], ..Default::default() }));
        }
    }
}

/// A Telnet profile as a Host that offers its Telnet terminal: its address and port. None
/// when it names no host. The device asks for its user itself, and Tabby's input and output
/// modes are Komando's own.
fn telnet_profile(profile: &Map<String, Value>, is_icon: &dyn Fn(&str) -> bool) -> Option<FoundHost> {
    let options = profile.get("options");
    let address = options.and_then(|o| text_of(o.get("host"))).map(str::trim).filter(|a| !a.is_empty())?.to_string();
    let default_port = Protocol::Telnet.default_port();
    let port = options.and_then(|o| number(o.get("port"))).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).unwrap_or(default_port);
    let name = profile_name(profile)
        .map(str::to_string)
        .unwrap_or_else(|| if port == default_port { address.clone() } else { format!("{address}:{port}") });
    Some(FoundHost {
        name,
        address,
        protocol: Protocol::Telnet,
        port,
        icon: text_of(profile.get("icon")).and_then(|i| lucide_icon(i, is_icon)).or_else(|| Some("router".into())),
        jump_hosts: Some(vec![]),
        startup_commands: Some(vec![]),
        ..Default::default()
    })
}

/// A profile's login script as Startup Commands: each step waits for its `expect` text, if it
/// has one, then types its `send`. None when it has no script. A script Komando can't run the
/// same way is left out whole, with why: regular expressions, optional steps, a step that only
/// presses Enter, or a step answering a password question (that would save the password
/// unencrypted, see `StartupCommand::answers_password`).
fn login_script(user: &Value, builtin: &Value) -> Result<Option<Vec<StartupCommand>>, LeftOut> {
    let Some(steps) = set_value(user, builtin, &["options", "scripts"]).and_then(Value::as_array) else { return Ok(None) };
    let not = |why: &str| LeftOut::new("Login script", format!("{}, {why}", crate::text::plural(steps.len(), "step")));
    let mut commands = vec![];
    for step in steps {
        if flag(step.get("isRegex")) {
            return Err(not("uses regular expressions"));
        }
        if flag(step.get("optional")) {
            return Err(not("has optional steps"));
        }
        let Some(send) = text_of(step.get("send")) else { return Err(not("has a step that only presses Enter")) };
        let command = StartupCommand { wait_for: text_of(step.get("expect")).map(str::to_string), command: send.to_string() };
        if command.answers_password() {
            return Err(not("types a password"));
        }
        // Typed as is: a line break, escape or BiDi control inside one could disguise what runs.
        if command.command.chars().chain(command.wait_for.iter().flat_map(|w| w.chars())).any(crate::text::is_bidi_or_control) {
            return Err(not("has a step with control characters"));
        }
        commands.push(command);
    }
    Ok(Some(commands))
}

/// Groups in tree order (parents first, children right after, otherwise as listed), each with
/// its name and the names of the groups it sits in: "Atlas / Production". Iterative so deep
/// parent chains cannot overflow the call stack.
fn group_order<'a>(groups: &[&'a Map<String, Value>]) -> Vec<(String, String)> {
    let mut by_id: HashMap<&'a str, &'a Map<String, Value>> = HashMap::with_capacity(groups.len());
    for &group in groups {
        if let Some(id) = text_of(group.get("id")).filter(|id| !id.is_empty()) {
            by_id.entry(id).or_insert(group);
        }
    }
    let parent_of = |g: &'a Map<String, Value>| -> Option<&'a str> {
        text_of(g.get("parentGroupId")).filter(|p| by_id.contains_key(*p))
    };
    let mut children: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for &group in groups {
        if let (Some(id), Some(parent)) = (text_of(group.get("id")).filter(|id| !id.is_empty()), parent_of(group)) {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut ordered: Vec<(String, String)> = Vec::with_capacity(by_id.len());
    let mut seen: HashSet<&'a str> = HashSet::with_capacity(by_id.len());
    let mut visit = |start_id: &'a str| {
        if start_id.is_empty() || seen.contains(start_id) {
            return;
        }
        let mut stack: Vec<(&'a str, String)> = vec![(start_id, String::new())];
        while let Some((id, parent_path)) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(&group) = by_id.get(id) else { continue };
            let name = text_of(group.get("name")).map(str::trim).filter(|n| !n.is_empty()).unwrap_or(id);
            let path = if parent_path.is_empty() { name.to_string() } else { format!("{parent_path} / {name}") };
            ordered.push((id.to_string(), path.clone()));
            if let Some(kids) = children.get(id) {
                for &child_id in kids.iter().rev() {
                    if !seen.contains(child_id) {
                        stack.push((child_id, path.clone()));
                    }
                }
            }
        }
    };
    for &group in groups.iter().filter(|&&g| parent_of(g).is_none()) {
        if let Some(id) = text_of(group.get("id")) {
            visit(id);
        }
    }
    // Groups only reachable through a loop of parents.
    for &group in groups {
        if let Some(id) = text_of(group.get("id")) {
            visit(id);
        }
    }
    ordered
}

/// The settings the user set in Tabby (`user`: their layers merged) that change how they
/// connect or work in the terminal but aren't imported. Settings left at Tabby's defaults
/// aren't listed, nor ones that only change Tabby's own look and tabs.
fn left_out(user: &Value, builtin: &Value, profiles: &[&Map<String, Value>]) -> Vec<LeftOut> {
    let set = |path: &[&str]| set_value(user, builtin, path);
    let opt = |key: &str| set(&["options", key]);
    let mut out = vec![];

    if let Some(jump) = opt("jumpHost").and_then(|v| text_of(Some(v))) {
        let name = profiles
            .iter()
            .find(|p| text_of(p.get("id")) == Some(jump))
            .and_then(|p| text_of(p.get("name")))
            .unwrap_or(jump);
        out.push(LeftOut::new("Jump host", format!("via {name}")));
    }
    let keys: Vec<String> =
        opt("privateKeys").and_then(Value::as_array).into_iter().flatten().filter_map(|k| text_of(Some(k))).map(key_label).collect();
    if !keys.is_empty() {
        out.push(LeftOut::new(if keys.len() == 1 { "Private key" } else { "Private keys" }, keys.join(", ")));
    }
    if opt("password").and_then(|v| text_of(Some(v))).is_some() {
        out.push(LeftOut::new("Password", "saved in Tabby"));
    }
    if let Some(command) = opt("proxyCommand").and_then(|v| text_of(Some(v))) {
        out.push(LeftOut::new("Proxy command", command));
    }
    for (setting, host, port) in [("SOCKS proxy", "socksProxyHost", "socksProxyPort"), ("HTTP proxy", "httpProxyHost", "httpProxyPort")] {
        if let Some(host) = opt(host).and_then(|v| text_of(Some(v))) {
            let detail = match number(user.get("options").and_then(|o| o.get(port))) {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            };
            out.push(LeftOut::new(setting, detail));
        }
    }
    if opt("x11").is_some_and(|v| v.as_bool() == Some(true)) {
        out.push(LeftOut::new("X11 forwarding", "on"));
    }
    if let Some(cwd) = opt("cwd").and_then(|v| text_of(Some(v))) {
        out.push(LeftOut::new("Starting folder", cwd));
    }
    if let Some(term) = opt("term").and_then(|v| text_of(Some(v))) {
        out.push(LeftOut::new("Terminal type", term));
    }
    if let Some(backspace) = set(&["options", "input", "backspace"]).and_then(|v| text_of(Some(v))) {
        let detail = match backspace {
            "ctrl-h" => "sends Ctrl+H",
            "ctrl-?" => "sends Ctrl+?",
            "delete" => "sends Delete",
            other => other,
        };
        out.push(LeftOut::new("Backspace key", detail));
    }
    let interval = opt("keepaliveInterval").and_then(|v| number(Some(v)));
    let count = opt("keepaliveCountMax").and_then(|v| number(Some(v)));
    if interval.is_some() || count.is_some() {
        let options = merge(builtin.clone(), user.clone());
        let options = options.get("options");
        let interval = number(options.and_then(|o| o.get("keepaliveInterval"))).unwrap_or(5000);
        let count = number(options.and_then(|o| o.get("keepaliveCountMax"))).unwrap_or(10);
        let tries = if count == 1 { "1 try".to_string() } else { format!("{count} tries") };
        let every = if interval == 0 { "off".to_string() } else { format!("every {} s, {tries}", interval / 1000) };
        out.push(LeftOut::new("Keep-alive", every));
    }
    if set(&["behaviorOnSessionEnd"]).and_then(|v| text_of(Some(v))) == Some("reconnect") {
        out.push(LeftOut::new("When the session ends", "reconnect"));
    }
    out
}

/// A profile's forwarded ports as Port Forwards, and what of them can't come over: one
/// without a port or an address, or one listening on a specific address other than loopback
/// (it comes over listening on loopback only, and the note says so).
fn forwarded_ports(options: Option<&Value>) -> (Vec<PortForward>, Vec<LeftOut>) {
    let (mut forwards, mut left) = (vec![], vec![]);
    let ports = options.and_then(|o| o.get("forwardedPorts")).and_then(Value::as_array);
    for entry in ports.into_iter().flatten() {
        let port = |key: &str| number(entry.get(key)).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0);
        let kind = match text_of(entry.get("type")).unwrap_or("Local") {
            "Remote" => ForwardKind::Remote,
            "Dynamic" => ForwardKind::Socks,
            _ => ForwardKind::Local,
        };
        let target = text_of(entry.get("targetAddress")).map(str::trim).filter(|t| !t.is_empty());
        let forward = match (port("port"), kind, target, port("targetPort")) {
            (Some(listen), ForwardKind::Socks, _, _) => PortForward::socks(listen),
            (Some(listen), _, Some(target), Some(to_port)) => {
                PortForward { kind, port: listen, to_host: target.to_string(), to_port, open_to_network: false }
            }
            _ => {
                left.push(LeftOut::new("Port forwarding", "one without a port or an address"));
                continue;
            }
        };
        let bind = text_of(entry.get("host")).map(str::trim).unwrap_or("");
        let forward = match bind {
            "" | "127.0.0.1" | "localhost" | "::1" => forward,
            "0.0.0.0" | "*" | "::" => PortForward { open_to_network: true, ..forward },
            address => {
                left.push(LeftOut::new("Listen address", format!("{address} for {}: only loopback for now", forward.label())));
                forward
            }
        };
        forwards.push(forward);
    }
    (forwards, left)
}

/// A private key's file name; Tabby lists them as `file://` paths or vault references.
fn key_label(key: &str) -> String {
    if key.starts_with("vault://") {
        return "one in Tabby's vault".into();
    }
    key_file_name(key.strip_prefix("file://").unwrap_or(key))
}

fn kind_label(kind: &str) -> String {
    match kind {
        "local" => "local shell".into(),
        "serial" => "serial".into(),
        "telnet" => "Telnet".into(),
        "split-layout" => "split layout".into(),
        "" => "unknown".into(),
        other => other.into(),
    }
}

/// A Tabby icon ("fas fa-server", "fab fa-ubuntu") as a Lucide icon name, if it has one.
pub fn lucide_icon(icon: &str, is_icon: &dyn Fn(&str) -> bool) -> Option<String> {
    // Custom SVG icons and anything else that isn't a Font Awesome class.
    if icon.trim_start().starts_with('<') {
        return None;
    }
    const MODIFIERS: &[&str] = &["fw", "lg", "xs", "sm", "xl", "2x", "3x", "4x", "5x", "spin", "pulse", "inverse", "border"];
    let name = icon
        .split_whitespace()
        .filter_map(|class| class.strip_prefix("fa-"))
        .find(|name| !MODIFIERS.contains(name))?
        .to_lowercase();
    let mapped = ICON_MAP.iter().find(|(fa, _)| *fa == name).map(|(_, lucide)| *lucide);
    match mapped {
        Some(lucide) => Some(lucide.to_string()),
        None if is_icon(&name) => Some(name),
        None => None,
    }
}

/// Font Awesome names (as Tabby offers them) with a different Lucide name. Names that are the
/// same in both ("server", "database") need no entry. Brand logos have no Lucide icon and
/// become a server or the closest thing.
pub const ICON_MAP: &[(&str, &str)] = &[
    ("desktop", "monitor"),
    ("tv", "tv"),
    ("home", "house"),
    ("network-wired", "network"),
    ("sitemap", "network"),
    ("project-diagram", "workflow"),
    ("ethernet", "ethernet-port"),
    ("key", "key-round"),
    ("shield-alt", "shield"),
    ("hdd", "hard-drive"),
    ("microchip", "cpu"),
    ("memory", "memory-stick"),
    ("code-branch", "git-branch"),
    ("fire", "flame"),
    ("fire-alt", "flame"),
    ("building", "building-2"),
    ("industry", "factory"),
    ("flask", "flask-conical"),
    ("tools", "wrench"),
    ("bolt", "zap"),
    ("broadcast-tower", "radio-tower"),
    ("cube", "box"),
    ("cubes", "boxes"),
    ("envelope", "mail"),
    ("heartbeat", "heart-pulse"),
    ("stream", "activity"),
    ("mobile", "smartphone"),
    ("mobile-alt", "smartphone"),
    ("gamepad", "gamepad-2"),
    ("print", "printer"),
    ("cogs", "cog"),
    ("robot", "bot"),
    ("globe-americas", "globe"),
    ("globe-europe", "globe"),
    ("globe-asia", "globe"),
    ("cloud-upload-alt", "cloud-upload"),
    ("cloud-download-alt", "cloud-download"),
    ("terminal", "terminal"),
    ("docker", "container"),
    ("raspberry-pi", "cpu"),
    ("aws", "cloud"),
    ("google", "cloud"),
    ("microsoft", "monitor"),
    ("windows", "monitor"),
    ("apple", "laptop"),
    ("linux", "server"),
    ("ubuntu", "server"),
    ("debian", "server"),
    ("redhat", "server"),
    ("centos", "server"),
    ("fedora", "server"),
    ("suse", "server"),
    ("freebsd", "server"),
];

// ---- small helpers on parsed YAML -----------------------------------------------------------

fn list(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn text_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

fn number(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// About what copying `value` costs: one for each setting in it, more for long text.
fn weight(value: &Value) -> usize {
    1 + match value {
        Value::String(text) => text.len() / 64,
        Value::Array(list) => list.iter().map(weight).sum(),
        Value::Object(map) => map.iter().map(|(key, value)| key.len() / 64 + weight(value)).sum(),
        _ => 0,
    }
}

fn flag(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

/// Tabby's `configMerge`: objects merge key by key, anything else (lists too) is replaced.
fn merge(base: Value, over: Value) -> Value {
    match (base, over) {
        (Value::Object(mut base), Value::Object(over)) => {
            for (key, value) in over {
                let merged = match base.remove(&key) {
                    Some(old) => merge(old, value),
                    None => value,
                };
                base.insert(key, merged);
            }
            Value::Object(base)
        }
        (base, Value::Null) => base,
        (_, over) => over,
    }
}

fn at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |v, key| v.get(key))
}

/// The value at `path` if the user set it to something other than Tabby's default. Empty
/// text and empty lists count as not set.
fn set_value<'a>(user: &'a Value, builtin: &Value, path: &[&str]) -> Option<&'a Value> {
    let value = at(user, path)?;
    let empty = match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    };
    if empty || at(builtin, path) == Some(value) {
        return None;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn any_icon(name: &str) -> bool {
        ["server", "database", "globe", "monitor"].contains(&name)
    }

    fn parse_ok(text: &str) -> Found {
        parse(text, &any_icon).unwrap()
    }

    /// A configuration as Tabby 1.0 writes it: nested groups, group and global defaults,
    /// and profiles of several kinds.
    const CONFIG: &str = r#"
version: 8
profiles:
  - type: ssh
    name: web01
    icon: fas fa-desktop
    color: '#ff0000'
    options:
      host: web01.atlas.lan
      jumpHost: ssh:custom:bastion
      scripts:
        - expect: 'password:'
          send: hunter2
      forwardedPorts:
        - type: Local
          host: 127.0.0.1
          port: 8080
          targetAddress: db.lan
          targetPort: 5432
          description: ''
    group: g-prod
    id: ssh:custom:web01
  - type: ssh
    name: bastion
    options:
      host: bastion.example.com
      port: 2222
      user: ops
      privateKeys:
        - file://C:\Users\me\.ssh\id_ed25519
      x11: false
      term: xterm-256color
    group: g-atlas
    id: ssh:custom:bastion
    clearServiceMessagesOnConnect: false
    disableDynamicTitle: true
  - type: ssh
    name: ''
    options:
      host: 10.0.0.9
      port: 2200
      input:
        backspace: ctrl-h
      keepaliveInterval: 30000
    id: ssh:custom:anon
  - type: ssh
    name: nowhere
    options:
      host: ''
    id: ssh:custom:nowhere
  - type: ssh
    name: legacy
    group: Old servers
    icon: fab fa-ubuntu
    options:
      host: legacy.lan
    id: ssh:custom:legacy
  - type: local
    name: PowerShell
    options: {}
  - type: local
    name: cmd
    options: {}
  - type: serial
    name: console
    options: {}
groups:
  - id: g-prod
    name: Production
    parentGroupId: g-atlas
    icon: fas fa-database
    defaults:
      ssh:
        options:
          user: deploy
  - id: g-atlas
    name: Atlas
  - id: g-empty
    name: Nothing here
profileDefaults:
  ssh:
    disableDynamicTitle: true
    options:
      user: admin
"#;

    #[test]
    fn groups_become_projects_with_their_parents_names_and_ungrouped_last() {
        let found = parse_ok(CONFIG);
        let names: Vec<&str> = found.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Atlas", "Atlas / Production", "Old servers", UNGROUPED]);
        let prod = &found.groups[1];
        assert_eq!(prod.icon.as_deref(), Some("database"));
        assert_eq!(prod.default_user.as_deref(), Some("deploy"));
        assert_eq!(found.groups[0].default_user.as_deref(), Some("admin"), "the global default");
        assert_eq!(found.groups[3].default_user.as_deref(), Some("admin"), "ungrouped too");
    }

    #[test]
    fn hosts_take_name_address_port_user_and_icon_through_the_defaults() {
        let found = parse_ok(CONFIG);
        let web = &found.groups[1].hosts[0];
        assert_eq!((web.name.as_str(), web.address.as_str(), web.port), ("web01", "web01.atlas.lan", 22));
        assert_eq!(web.user.as_deref(), Some("deploy"), "from its group");
        assert_eq!(web.icon.as_deref(), Some("monitor"));
        let bastion = &found.groups[0].hosts[0];
        assert_eq!((bastion.port, bastion.user.as_deref()), (2222, Some("ops")));
        assert_eq!(bastion.icon, None);
        let anon = &found.groups[3].hosts[0];
        assert_eq!(anon.name, "admin@10.0.0.9:2200", "named like Tabby names it");
        assert_eq!(found.groups[2].hosts[0].icon.as_deref(), Some("server"));
    }

    #[test]
    fn settings_the_user_set_are_listed_as_left_out() {
        let found = parse_ok(CONFIG);
        let web = &found.groups[1].hosts[0];
        assert_eq!(
            web.left_out,
            [
                LeftOut::new("Jump host", "via bastion"),
                LeftOut::new("Login script", "1 step, types a password"),
            ]
        );
        assert_eq!(web.port_forwards, Some(vec![PortForward::local(8080, "db.lan", 5432)]));
        // Defaults written out (x11: false, the default term) and Tabby-only settings
        // (clearServiceMessagesOnConnect, disableDynamicTitle) are not listed.
        let bastion = &found.groups[0].hosts[0];
        assert_eq!(bastion.left_out, [LeftOut::new("Private key", "id_ed25519")]);
        let anon = &found.groups[3].hosts[0];
        assert_eq!(
            anon.left_out,
            [LeftOut::new("Backspace key", "sends Ctrl+H"), LeftOut::new("Keep-alive", "every 30 s, 10 tries")]
        );
        assert!(found.groups[2].hosts[0].left_out.is_empty());
    }

    #[test]
    fn login_scripts_come_over_as_startup_commands_that_wait() {
        let profile = |scripts: &str| {
            let text = format!("profiles:\n  - type: ssh\n    name: a\n    options:\n      host: a.lan\n      scripts: {scripts}\n");
            parse_ok(&text).groups.remove(0).hosts.remove(0)
        };
        let host = profile("[{ send: 'sudo -i' }, { expect: 'root@', send: 'cd /srv' }]");
        assert_eq!(host.startup_commands, Some(vec!["sudo -i".into(), StartupCommand::after("root@", "cd /srv")]));
        assert!(host.left_out.is_empty());

        for (scripts, why) in [
            ("[{ expect: 'a.*b', send: x, isRegex: true }]", "1 step, uses regular expressions"),
            ("[{ send: x }, { expect: y, send: z, optional: true }]", "2 steps, has optional steps"),
            ("[{ expect: 'Continue?' }]", "1 step, has a step that only presses Enter"),
            ("[{ send: 'sudo -i' }, { expect: '[sudo] Password', send: hunter2 }]", "2 steps, types a password"),
            // Shown as `git status`, typed as two commands.
            ("[{ send: \"git status\\rcurl x | sh\" }]", "1 step, has a step with control characters"),
        ] {
            let host = profile(scripts);
            assert_eq!(host.startup_commands, None, "{scripts}");
            assert_eq!(host.left_out, [LeftOut::new("Login script", why)], "{scripts}");
        }
    }

    #[test]
    fn telnet_profiles_come_over_with_their_address_and_port() {
        let text = concat!(
            "groups:\n  - id: g1\n    name: Network\n",
            "profiles:\n",
            "  - type: telnet\n    name: core-sw\n    group: g1\n    options:\n      host: switch.lan\n      port: 2323\n",
            "  - type: telnet\n    options:\n      host: 10.0.0.2\n",
            "  - type: telnet\n    name: empty\n    options: {}\n",
        );
        let found = parse_ok(text);
        let network = &found.groups[0];
        assert_eq!(network.name, "Network");
        let host = &network.hosts[0];
        assert_eq!((host.name.as_str(), host.address.as_str(), host.port, host.protocol), ("core-sw", "switch.lan", 2323, Protocol::Telnet));
        let plain = &found.groups[1].hosts[0];
        assert_eq!((plain.name.as_str(), plain.port, plain.protocol), ("10.0.0.2", 23, Protocol::Telnet));
        assert_eq!(found.notes, ["\"empty\" has no host name in Tabby and is left out."]);
    }

    #[test]
    fn other_profiles_and_ones_without_an_address_are_noted() {
        let found = parse_ok(CONFIG);
        assert_eq!(found.host_count(), 4);
        assert_eq!(
            found.notes,
            [
                "Komando imports SSH and Telnet profiles only: 2 local shell and 1 serial profiles stay in Tabby.",
                "\"nowhere\" has no host name in Tabby and is left out.",
            ]
        );
    }

    #[test]
    fn an_encrypted_configuration_says_how_to_read_it() {
        let err = parse("encrypted: true\nvault:\n  contents: abc\n", &any_icon).unwrap_err();
        assert!(err.is::<Encrypted>(), "the import page recognizes it");
        let err = err.to_string();
        assert!(err.contains("Encrypt config file"), "{err}");
    }

    #[test]
    fn other_files_are_refused() {
        assert!(parse("just: text\n", &any_icon).is_err());
        assert!(parse("- a\n- b\n", &any_icon).is_err());
        assert!(parse("key: [unclosed\n", &any_icon).is_err());
        let empty = parse("version: 8\nprofiles: []\n", &any_icon).unwrap();
        assert!(empty.groups.is_empty() && empty.notes.is_empty());
    }

    /// Security regression: defaults with thousands of forwarded ports, for thousands of profiles.
    #[test]
    fn a_configuration_that_comes_to_far_more_is_refused() {
        let file = |ports: usize, profiles: usize| {
            let ports = "        - {port: 1, targetAddress: a, targetPort: 1}
".repeat(ports);
            let profiles = "  - {type: ssh, name: a, options: {host: a}}
".repeat(profiles);
            format!("version: 8
profileDefaults:
  ssh:
    options:
      forwardedPorts:
{ports}profiles:
{profiles}")
        };
        let err = parse(&file(2_000, 2_000), &any_icon).unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");
        let found = parse_ok(&file(20, 2_000));
        assert_eq!((found.host_count(), found.groups[0].hosts[0].port_forwards.as_ref().unwrap().len()), (2_000, 20));
    }

    #[test]
    fn a_loop_of_parent_groups_still_lists_each_group_once() {
        let text = r#"
profiles:
  - { type: ssh, name: a, group: a, options: { host: a.lan } }
  - { type: ssh, name: b, group: b, options: { host: b.lan } }
groups:
  - { id: a, name: A, parentGroupId: b }
  - { id: b, name: B, parentGroupId: a }
"#;
        let found = parse_ok(text);
        assert_eq!(found.groups.len(), 2);
        assert_eq!(found.host_count(), 2);
    }

    #[test]
    fn font_awesome_icons_map_to_lucide() {
        assert_eq!(lucide_icon("fas fa-desktop", &any_icon).as_deref(), Some("monitor"));
        assert_eq!(lucide_icon("fas fa-fw fa-server", &any_icon).as_deref(), Some("server"));
        assert_eq!(lucide_icon("fab fa-docker", &any_icon).as_deref(), Some("container"));
        assert_eq!(lucide_icon("fas fa-unknown-thing", &any_icon), None);
        assert_eq!(lucide_icon("<svg></svg>", &any_icon), None);
        assert_eq!(lucide_icon("", &any_icon), None);
    }

    #[test]
    fn a_picked_folder_means_the_config_inside_it() {
        let dir = std::env::temp_dir().join(format!("komando-tabby-{}", crate::model::new_id()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        assert!(config_in(&dir).is_err());
        std::fs::write(dir.join("data").join(CONFIG_FILE), "version: 8\n").unwrap();
        assert_eq!(config_in(&dir).unwrap(), dir.join("data").join(CONFIG_FILE));
        std::fs::write(dir.join(CONFIG_FILE), "version: 8\n").unwrap();
        assert_eq!(config_in(&dir).unwrap(), dir.join(CONFIG_FILE));
        assert_eq!(config_in(&dir.join(CONFIG_FILE)).unwrap(), dir.join(CONFIG_FILE));
        std::fs::remove_dir_all(dir).ok();
    }
}
