//! Reading Hosts from OpenSSH's client configuration, `~/.ssh/config`.
//!
//! Each `Host` block that names a host (not only patterns such as `*.lan`) becomes one host,
//! named after its first such name. Its settings are what `ssh` would use for that name: every
//! block whose patterns match it, in file order, and for each keyword the first value found
//! (see ssh_config(5)), so `Host *` defaults at the end fill in what a host leaves out. `Include`
//! is followed, with `*` and `?` in file names, relative to `~/.ssh`; inside a `Host` or `Match`
//! block only for the hosts that block applies to.
//!
//! Komando takes over the name, `HostName` (with `%h`), `Port`, `User`, `ProxyJump` (as Jump
//! Hosts, each looked up in the same file, as `ssh` does) and `LocalForward`, `RemoteForward`
//! and `DynamicForward` (as Port Forwards), `ForwardAgent yes` and `IdentityAgent none`. Settings
//! that change how `ssh` connects but don't come over are listed per host, such as
//! `IdentityFile` (keys stay where they are, see docs/adr/0016-importing-from-the-ssh-config.md)
//! and `ProxyCommand`.
//! `Match` blocks count when they depend only on the name (`all`, `host`, `originalhost`,
//! `final`); one that depends on the user, a command or the network is left out with a note.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::{Found, FoundGroup, FoundHost, LeftOut, join_and, key_file_name};
use crate::model::{ForwardKind, JumpHost, PortForward};
use crate::text::wildcard;

/// The project the hosts go into.
pub const GROUP: &str = "SSH config";

/// How deep `Include` and `ProxyJump` are followed, as a guard against loops.
const MAX_DEPTH: usize = 16;
/// Cumulative limits across all `Include` reads in one config (blocks DAG include bombs).
const MAX_INCLUDE_READS: usize = 128;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_EXPANDED_LINES: usize = 50_000;
/// How much of the configuration is gone through for all its hosts together, in bytes. Each host
/// gets the settings of every block that matches it, so a file within the limits above (thousands of
/// hosts, and a `Host *` with thousands of forwards) could still come to more than memory holds.
/// 5000 hosts with 200 patterns and 30 settings each come to about a quarter of this.
const MAX_HOST_BYTES: usize = 128 * 1024 * 1024;

/// `~/.ssh`, where the configuration lives and relative `Include`s start.
pub fn ssh_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".ssh"))
}

/// The user's SSH configuration, if there is one.
pub fn find_config() -> Option<PathBuf> {
    ssh_dir().map(|dir| dir.join("config")).filter(|path| path.is_file())
}

/// Read the configuration at `path` and the files it includes. Relative `Include`s start in
/// `~/.ssh`, as they do for `ssh`, or next to `path` when there is no home folder.
pub fn read(path: &Path) -> Result<Found> {
    let text = crate::text::read_string_bounded(path, MAX_FILE_BYTES)
        .with_context(|| format!("reading {}", path.display()))?;
    let path_id = identity(path);
    let own_ssh = ssh_dir().filter(|dir| path_id.starts_with(identity(dir)));
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let (base, restrict_to) = match own_ssh {
        Some(dir) => (dir, None),
        // An untrusted file picked outside ~/.ssh may only include siblings inside its own folder.
        None => (parent.clone(), Some(identity(&parent))),
    };
    let home = dirs::home_dir();
    let mut includes = Includes::new(&base, home.as_deref());
    includes.restrict_to = restrict_to;
    includes.chain.push(path_id);
    let mut lines = vec![];
    expand(&text, &mut includes, 0, &mut lines);
    let mut found = found(&lines);
    found.notes.extend(includes.notes());
    Ok(found)
}

/// Where `Include`s are looked up, and the files on the way to the one being read, so one that
/// includes a file it is itself included from isn't read again. `ssh` stops such a loop with
/// an error; following it would read the files again at every level, as many times over as
/// they have `Include`s, to the power of `MAX_DEPTH`.
struct Includes<'a> {
    base: &'a Path,
    home: Option<&'a Path>,
    /// When set, `Include` targets must canonicalize inside this directory.
    restrict_to: Option<PathBuf>,
    /// The files being read, outermost first, as `identity` gives them.
    chain: Vec<PathBuf>,
    /// Total included files read so far across the entire expansion.
    reads: usize,
    /// Stopped reading further includes after hitting the cumulative budget.
    truncated: bool,
    /// Included files left out: they loop back, or aren't regular files.
    looped: Vec<PathBuf>,
    not_files: Vec<PathBuf>,
}

impl<'a> Includes<'a> {
    fn new(base: &'a Path, home: Option<&'a Path>) -> Self {
        Self { base, home, restrict_to: None, chain: vec![], reads: 0, truncated: false, looped: vec![], not_files: vec![] }
    }

    /// Notes for the review on what was left out.
    fn notes(&self) -> Vec<String> {
        let list = |paths: &[PathBuf]| join_and(&paths.iter().map(|p| format!("Include {}", p.display())).collect::<Vec<_>>());
        let mut notes = vec![];
        if let [one] = self.looped.as_slice() {
            notes.push(format!("{} is left out: it loops back to a file that includes it, which ssh refuses too.", list(std::slice::from_ref(one))));
        } else if !self.looped.is_empty() {
            notes.push(format!("{} are left out: they loop back to a file that includes them, which ssh refuses too.", list(&self.looped)));
        }
        if let [one] = self.not_files.as_slice() {
            notes.push(format!("{} is left out: it isn't a file.", list(std::slice::from_ref(one))));
        } else if !self.not_files.is_empty() {
            notes.push(format!("{} are left out: they aren't files.", list(&self.not_files)));
        }
        if self.truncated {
            notes.push("Some Include files were left out because the configuration exceeded Komando's size limit.".into());
        }
        notes
    }
}

/// One name for a file however it is reached (through `..`, a link or another spelling).
fn identity(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A keyword and its arguments, keyword in lower case.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    key: String,
    args: Vec<String>,
}

/// Split one line into keyword and arguments: `Key value`, `Key=value` or `Key = value`, with
/// double quotes around arguments that have spaces. None for blank lines and comments.
fn parse_line(raw: &str) -> Option<Line> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let key = line[..end].to_ascii_lowercase();
    let rest = line[end..].trim_start();
    // One `=` may stand between keyword and value.
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    let mut args = vec![];
    let mut current = String::new();
    let (mut quoted, mut started) = (false, false);
    for c in rest.chars() {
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
            // A comment after the arguments.
            '#' if !quoted && !started => break,
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    Some(Line { key, args })
}

/// Marks where an included file's lines start and end in the expanded lines. A keyword read from
/// a file never has a space in it, so these can't be mistaken for one.
const ENTER: &str = " enter";
const LEAVE: &str = " leave";

/// The lines of `text` with every `Include` replaced by the lines of the files it names, each
/// file between an `ENTER` and a `LEAVE` line. As in `ssh`, an included file starts in the block
/// its `Include` sits in and only counts when that block applies, so a `Host` or `Match` line in
/// it can't reach hosts the block doesn't, and the block around the `Include` goes on after each
/// file (see `Settings::for_host`).
fn expand(text: &str, includes: &mut Includes, depth: usize, out: &mut Vec<Line>) {
    for line in text.lines().filter_map(parse_line) {
        if out.len() >= MAX_EXPANDED_LINES {
            includes.truncated = true;
            break;
        }
        match line.key.as_str() {
            "include" if depth < MAX_DEPTH => {
                for pattern in &line.args {
                    for file in include_files(pattern, includes.base, includes.home) {
                        if includes.reads >= MAX_INCLUDE_READS || out.len() >= MAX_EXPANDED_LINES {
                            includes.truncated = true;
                            break;
                        }
                        if let Some(root) = &includes.restrict_to
                            && !identity(&file).starts_with(root)
                        {
                            continue;
                        }
                        let Ok(meta) = std::fs::metadata(&file) else { continue };
                        // A device or pipe (`/dev/zero`, `/dev/stdin`) would never end.
                        if !meta.is_file() {
                            if !includes.not_files.contains(&file) {
                                includes.not_files.push(file);
                            }
                            continue;
                        }
                        let id = identity(&file);
                        if includes.chain.contains(&id) {
                            if !includes.looped.contains(&file) {
                                includes.looped.push(file);
                            }
                            continue;
                        }
                        includes.reads += 1;
                        if let Ok(text) = crate::text::read_string_bounded(&file, MAX_FILE_BYTES) {
                            includes.chain.push(id);
                            out.push(Line { key: ENTER.into(), args: vec![] });
                            expand(&text, includes, depth + 1, out);
                            out.push(Line { key: LEAVE.into(), args: vec![] });
                            includes.chain.pop();
                        }
                    }
                }
            }
            _ => out.push(line),
        }
    }
}

/// Reject UNC/device paths (which would trigger Windows SMB/NTLMv2 auth) and `..` traversal.
fn is_safe_include_pattern(pattern: &str) -> bool {
    if pattern.is_empty()
        || pattern.starts_with(r"\\")
        || pattern.starts_with("//")
        || pattern.starts_with(r"\??\")
        || pattern.chars().any(char::is_control)
    {
        return false;
    }
    !Path::new(pattern).components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// The files an `Include` names: `~` is the home folder, a relative path starts in `base`,
/// and `*` or `?` in the file name match files in that folder, in name order.
fn include_files(pattern: &str, base: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    if !is_safe_include_pattern(pattern) {
        return vec![];
    }
    let path = match (pattern.strip_prefix("~/").or_else(|| pattern.strip_prefix("~\\")), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ if Path::new(pattern).is_absolute() => PathBuf::from(pattern),
        _ => base.join(pattern),
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let Some(dir) = path.parent() else { return vec![] };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        // As glob(3) does, a wildcard doesn't match a leading dot: editors' `.config.swp`.
        .filter(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            (!file.starts_with('.') || name.starts_with('.')) && wildcard(&name, &file)
        })
        .map(|entry| entry.path())
        // Links count as what they point at: dotfile managers link their files in here.
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

/// Whether a `Host` line's patterns take `name`: one of them matches and none of its negated
/// (`!`) ones does.
fn host_matches(patterns: &[String], name: &str) -> bool {
    // Every alias is compared with every Host block. Most are literal ASCII names.
    let matches = |pattern: &str| {
        if pattern == "*" {
            true
        } else if pattern.is_ascii() && name.is_ascii() && !pattern.contains(['*', '?']) {
            pattern.eq_ignore_ascii_case(name)
        } else {
            wildcard(&pattern.to_lowercase(), &name.to_lowercase())
        }
    };
    let mut matched = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if matches(negated) {
                return false;
            }
        } else if !matched {
            matched = matches(pattern);
        }
    }
    matched
}

/// One criterion of a `Match` line Komando can check before connecting.
#[derive(Debug, PartialEq)]
struct Criterion {
    negated: bool,
    kind: CriterionKind,
}

#[derive(Debug, PartialEq)]
enum CriterionKind {
    /// `all`, and `final` (the last pass, which reading the whole file is).
    Always,
    /// `canonical`: Komando doesn't canonicalize host names, so never.
    Never,
    /// `host`: the patterns, against the host name found so far.
    Host(Vec<String>),
    /// `originalhost`: the patterns, against the name as typed.
    OriginalHost(Vec<String>),
}

impl Criterion {
    fn holds(&self, name: &str, host_name: &str) -> bool {
        let held = match &self.kind {
            CriterionKind::Always => true,
            CriterionKind::Never => false,
            CriterionKind::Host(patterns) => host_matches(patterns, host_name),
            CriterionKind::OriginalHost(patterns) => host_matches(patterns, name),
        };
        held != self.negated
    }
}

/// A `Match` line's criteria, all of which must hold. None when one depends on what only
/// connecting tells (`user`, `localuser`, `exec`, `localnetwork`, `tagged` and the like).
fn match_criteria(args: &[String]) -> Option<Vec<Criterion>> {
    let mut criteria = vec![];
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (negated, keyword) = match arg.strip_prefix('!') {
            Some(keyword) => (true, keyword.to_ascii_lowercase()),
            None => (false, arg.to_ascii_lowercase()),
        };
        let patterns = |list: &String| list.split(',').map(str::to_string).collect::<Vec<_>>();
        let kind = match keyword.as_str() {
            "all" | "final" => CriterionKind::Always,
            "canonical" => CriterionKind::Never,
            "host" => CriterionKind::Host(patterns(args.next()?)),
            "originalhost" => CriterionKind::OriginalHost(patterns(args.next()?)),
            _ => return None,
        };
        criteria.push(Criterion { negated, kind });
    }
    (!criteria.is_empty()).then_some(criteria)
}

fn is_pattern(name: &str) -> bool {
    name.starts_with('!') || name.contains(['*', '?'])
}

/// One host's settings: for each keyword the first value, except those `ssh` collects from
/// every matching block.
#[derive(Default)]
struct Settings {
    values: Vec<(String, Vec<String>)>,
}

/// Keywords whose every occurrence counts, not only the first.
const MULTIPLE: [&str; 6] = ["localforward", "remoteforward", "dynamicforward", "identityfile", "certificatefile", "sendenv"];

/// The lines of an expanded configuration, and where in them a name's settings can be. Every host
/// is looked up in every block; most blocks name one host, so going through all lines for each
/// took nearly half a second for a file with 2000.
struct Config<'a> {
    lines: &'a [Line],
    /// The lines that start a block (`Host`, `Match`) or a file, or end one: until the next of
    /// them, all lines apply to a host or none does.
    starts: Vec<usize>,
    /// Of `starts`, by index: the `Host` lines that name hosts without a pattern, by each name in
    /// lower case.
    named: HashMap<String, Vec<usize>>,
    /// Of `starts`, by index: every other one, which can matter to any name.
    open: Vec<usize>,
    /// How much has been gone through for the names looked up so far (see `MAX_HOST_BYTES`).
    read: Cell<usize>,
}

impl<'a> Config<'a> {
    fn new(lines: &'a [Line]) -> Self {
        let mut config = Self { lines, starts: vec![], named: HashMap::new(), open: vec![], read: Cell::new(0) };
        for (i, line) in lines.iter().enumerate() {
            if !matches!(line.key.as_str(), ENTER | LEAVE | "host" | "match") {
                continue;
            }
            let at = config.starts.len();
            config.starts.push(i);
            if line.key == "host" && line.args.iter().all(|name| name.is_ascii() && !is_pattern(name)) {
                for name in &line.args {
                    config.named.entry(name.to_ascii_lowercase()).or_default().push(at);
                }
            } else {
                config.open.push(at);
            }
        }
        config
    }

    /// Count `bytes` more as gone through.
    fn spend(&self, bytes: usize) {
        self.read.set(self.read.get().saturating_add(bytes));
    }

    /// `MAX_HOST_BYTES` are used up: what is looked up from now on isn't complete.
    fn exhausted(&self) -> bool {
        self.read.get() > MAX_HOST_BYTES
    }

    /// The `starts` that can matter to `name`, by index and in file order. The others are `Host`
    /// lines that don't match it.
    fn starts_for(&self, name: &str) -> Vec<usize> {
        // Lower case of a character outside ASCII can be one in it (the Kelvin sign's is `k`), so
        // only an ASCII name is sure not to match what `named` leaves out.
        if !name.is_ascii() {
            return (0..self.starts.len()).collect();
        }
        let named = self.named.get(&name.to_ascii_lowercase()).map(Vec::as_slice).unwrap_or_default();
        let mut starts: Vec<usize> = self.open.iter().chain(named).copied().collect();
        starts.sort_unstable();
        // `Host web web` names it twice.
        starts.dedup();
        starts
    }
}

impl Settings {
    /// What `ssh` uses for `name`: the lines before the first `Host` or `Match` and those of
    /// every `Host` or `Match` block that matches it, in included files only those whose
    /// `Include` sits in a block that does.
    fn for_host(config: &Config, name: &str) -> Self {
        Self::walk(config, name, None).0
    }

    /// `for_host`, and whether the `Host` line `block`, which names `name`, is read for it at
    /// all: not in a file included from a block that doesn't apply to it.
    fn walk(config: &Config, name: &str, block: Option<usize>) -> (Self, bool) {
        let lines = config.lines;
        let mut settings = Settings::default();
        let mut read = false;
        // Whether the current file is read, and the block it sits in applies.
        let (mut gate, mut applies) = (true, true);
        // For each file being read, the gate and block of the file that includes it.
        let mut outer: Vec<(bool, bool)> = vec![];
        if config.exhausted() {
            return (settings, read);
        }
        settings.take(&lines[..config.starts.first().copied().unwrap_or(lines.len())], config);
        let mut next = 0;
        let starts = config.starts_for(name);
        config.spend(starts.len() * 16);
        for at in starts {
            // The blocks skipped since the last one don't match: none applies here.
            if at != next {
                applies = false;
            }
            next = at + 1;
            let start = config.starts[at];
            let line = &lines[start];
            if block == Some(start) {
                read = gate;
            }
            match line.key.as_str() {
                ENTER => {
                    outer.push((gate, applies));
                    gate = gate && applies;
                }
                LEAVE => {
                    (gate, applies) = outer.pop().unwrap_or((true, applies));
                }
                "host" => applies = gate && host_matches(&line.args, name),
                _ => {
                    applies = gate && {
                        let host_name = usable_host_name(&settings, name).unwrap_or_else(|| name.to_string());
                        match_criteria(&line.args).is_some_and(|criteria| criteria.iter().all(|c| c.holds(name, &host_name)))
                    };
                }
            }
            if gate && applies {
                let end = config.starts.get(next).copied().unwrap_or(lines.len());
                settings.take(&lines[start + 1..end], config);
            }
        }
        (settings, read)
    }

    /// Take the lines of a block that applies.
    fn take(&mut self, lines: &[Line], config: &Config) {
        for line in lines {
            if config.exhausted() {
                return;
            }
            config.spend(64 + line.args.iter().map(String::len).sum::<usize>());
            if MULTIPLE.contains(&line.key.as_str()) || !self.values.iter().any(|(k, _)| *k == line.key) {
                self.values.push((line.key.clone(), line.args.clone()));
            }
        }
    }

    fn first(&self, key: &str) -> Option<&str> {
        self.values.iter().find(|(k, _)| k == key).and_then(|(_, args)| args.first()).map(String::as_str)
    }

    fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a [String]> + 'a {
        self.values.iter().filter(move |(k, _)| k == key).map(|(_, args)| args.as_slice())
    }

    fn is_yes(&self, key: &str) -> bool {
        self.first(key).is_some_and(|v| v.eq_ignore_ascii_case("yes"))
    }
}

/// A yes/no setting's value; None for anything else (`ForwardAgent` also takes a socket).
fn yes_or_no(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("yes") {
        Some(true)
    } else if value.eq_ignore_ascii_case("no") {
        Some(false)
    } else {
        None
    }
}

/// Where a name leads: its `HostName` (with `%h` for the name itself), port and user.
fn address_of(settings: &Settings, name: &str) -> (String, u16, Option<String>) {
    let address = usable_host_name(settings, name).unwrap_or_else(|| name.to_string());
    let port = settings.first("port").and_then(|p| p.parse::<u16>().ok()).filter(|p| *p != 0).unwrap_or(22);
    let user = settings.first("user").filter(|u| !u.contains('%')).map(str::to_string);
    (address, port, user)
}

/// The address a `HostName` gives `name`, if it is one: `%h` expanded, and not empty
/// (`HostName ""` would leave the host nothing to connect to).
fn usable_host_name(settings: &Settings, name: &str) -> Option<String> {
    settings.first("hostname").and_then(|h| expand_host_name(h, name)).filter(|address| !address.trim().is_empty())
}

/// A `HostName` with its tokens replaced: `%h` is the name it is looked up by and `%%` a
/// percent sign, read left to right. None if it has another token, which `ssh` doesn't take
/// there either.
fn expand_host_name(value: &str, name: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '%' => match chars.next()? {
                'h' => out.push_str(name),
                '%' => out.push('%'),
                _ => return None,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

/// `[user@]host[:port]` or `ssh://[user@]host[:port]`, IPv6 addresses in brackets.
fn parse_jump(text: &str) -> Option<(Option<String>, String, Option<u16>)> {
    let text = text.strip_prefix("ssh://").unwrap_or(text);
    let (user, rest) = match text.rsplit_once('@') {
        Some((user, rest)) => (Some(user.to_string()), rest),
        None => (None, text),
    };
    let (host, port) = match rest.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None if rest.matches(':').count() == 1 => {
            let (host, port) = rest.split_once(':')?;
            (host, Some(port))
        }
        None => (rest, None),
    };
    let port = match port {
        Some(port) => Some(port.parse::<u16>().ok().filter(|p| *p != 0)?),
        None => None,
    };
    (!host.is_empty()).then(|| (user, host.to_string(), port))
}

/// The Jump Hosts on the way to a host whose `ProxyJump` is `jumps`, each looked up in the
/// file as `ssh -J` does. The first one's own `ProxyJump` comes before it; the later ones are
/// reached through the one before them, which overrides theirs. None if one can't be read.
fn route(config: &Config, jumps: &str, depth: usize, left: &mut Vec<LeftOut>) -> Option<Vec<JumpHost>> {
    if jumps.eq_ignore_ascii_case("none") {
        return Some(vec![]);
    }
    if depth >= MAX_DEPTH {
        return None;
    }
    let mut route = vec![];
    for (i, jump) in jumps.split(',').enumerate() {
        if config.exhausted() {
            return None;
        }
        let (user, name, port) = parse_jump(jump.trim())?;
        let settings = Settings::for_host(config, &name);
        if let Some(before) = settings.first("proxyjump").filter(|_| i == 0) {
            route.extend(self::route(config, before, depth + 1, left)?);
        }
        let (address, config_port, config_user) = address_of(&settings, &name);
        // What signs in to the hop, or reaches it, but doesn't come over with it.
        for hop in hop_left_out(&settings) {
            let entry = LeftOut::new(format!("{} of jump host {name}", hop.setting), hop.detail);
            if !left.contains(&entry) {
                left.push(entry);
            }
        }
        route.push(JumpHost { address, port: port.unwrap_or(config_port), user: user.or(config_user), credential: None });
    }
    Some(route)
}

/// What of a Jump Host's own settings matters for signing in to it or reaching it, and
/// doesn't come over: its keys, certificate, proxy command, and a host name or user with
/// tokens.
fn hop_left_out(settings: &Settings) -> Vec<LeftOut> {
    const HOP: [&str; 6] = ["Private key", "Private keys", "Certificate", "Proxy command", "Host name", "User"];
    left_out(settings).into_iter().filter(|l| HOP.contains(&l.setting.as_str())).collect()
}

/// `[bind_address:]port`, the bind address `None` when not given. IPv6 addresses are in
/// brackets; `bind/port` is OpenSSH's other spelling.
fn parse_listen(text: &str) -> Option<(Option<String>, u16)> {
    if is_socket_path(text) {
        return None;
    }
    let (bind, port) = if let Some(rest) = text.strip_prefix('[') {
        let (bind, port) = rest.split_once("]:")?;
        (Some(bind), port)
    } else if let Some((bind, port)) = text.rsplit_once(['/', ':']) {
        (Some(bind), port)
    } else {
        (None, text)
    };
    let port = port.parse::<u16>().ok().filter(|p| *p != 0)?;
    Some((bind.map(str::to_string), port))
}

/// A Unix socket's path, which `ssh` tells from an address by its leading `/` or `~`.
fn is_socket_path(text: &str) -> bool {
    text.starts_with('/') || text.starts_with('~')
}

/// `host:port`, `[v6]:port` or `host/port`.
fn parse_target(text: &str) -> Option<(String, u16)> {
    if is_socket_path(text) {
        return None;
    }
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        rest.split_once("]:")?
    } else {
        text.rsplit_once(['/', ':'])?
    };
    let port = port.parse::<u16>().ok().filter(|p| *p != 0)?;
    (!host.is_empty()).then(|| (host.to_string(), port))
}

/// The host's Port Forwards, and what of them doesn't come over: Unix sockets, a `RemoteForward`
/// without an address (a SOCKS proxy on the server), or a bind address other than loopback or
/// every interface (it comes over on loopback).
fn forwards(settings: &Settings) -> (Vec<PortForward>, Vec<LeftOut>) {
    let (mut forwards, mut left) = (vec![], vec![]);
    // `ssh` drops every forward the configuration sets up; like other settings, the first
    // `ClearAllForwardings` found decides.
    if settings.is_yes("clearallforwardings") {
        return (forwards, left);
    }
    let gateway = settings.is_yes("gatewayports");
    let kinds = [("localforward", ForwardKind::Local), ("remoteforward", ForwardKind::Remote), ("dynamicforward", ForwardKind::Socks)];
    for (key, kind) in kinds {
        for args in settings.all(key) {
            let spec = args.join(" ");
            let listen = args.first().and_then(|a| parse_listen(a));
            let target = args.get(1).and_then(|a| parse_target(a));
            let forward = match (kind, listen, target) {
                (ForwardKind::Socks, Some((bind, port)), _) => (bind, PortForward::socks(port)),
                (ForwardKind::Socks, None, _) => {
                    left.push(LeftOut::new("Port forwarding", format!("DynamicForward {spec}")));
                    continue;
                }
                (_, Some((bind, port)), Some((to_host, to_port))) => {
                    (bind, PortForward { kind, port, to_host, to_port, open_to_network: false })
                }
                (ForwardKind::Remote, Some(_), None) if args.len() == 1 => {
                    left.push(LeftOut::new("Port forwarding", format!("RemoteForward {spec} (a SOCKS proxy on the server)")));
                    continue;
                }
                _ => {
                    let name = if kind == ForwardKind::Local { "LocalForward" } else { "RemoteForward" };
                    left.push(LeftOut::new("Port forwarding", format!("{name} {spec}")));
                    continue;
                }
            };
            let (bind, forward) = forward;
            let forward = match bind.as_deref() {
                // `ssh` binds a Local forward without an address to every interface when
                // GatewayPorts is on; a Remote one is up to the server.
                None => PortForward { open_to_network: gateway && kind.listens_here(), ..forward },
                Some("localhost" | "127.0.0.1" | "::1") => forward,
                Some("" | "*" | "0.0.0.0" | "::") => PortForward { open_to_network: true, ..forward },
                Some(address) => {
                    left.push(LeftOut::new("Listen address", format!("{address} for {}: only loopback for now", forward.label())));
                    forward
                }
            };
            forwards.push(forward);
        }
    }
    (forwards, left)
}

/// The settings that change how `ssh` connects or behaves once connected but don't come over.
fn left_out(settings: &Settings) -> Vec<LeftOut> {
    let mut out = vec![];
    let names = |key: &str| -> Vec<String> { settings.all(key).flatten().map(|path| key_file_name(path)).collect() };
    let keys = names("identityfile");
    if !keys.is_empty() {
        out.push(LeftOut::new(if keys.len() == 1 { "Private key" } else { "Private keys" }, join_and(&keys)));
    }
    let certificates = names("certificatefile");
    if !certificates.is_empty() {
        out.push(LeftOut::new("Certificate", join_and(&certificates)));
    }
    if let Some(command) = settings.first("proxycommand").filter(|c| !c.eq_ignore_ascii_case("none")) {
        let full = settings.values.iter().find(|(k, _)| k == "proxycommand").map(|(_, a)| a.join(" ")).unwrap_or_else(|| command.to_string());
        out.push(LeftOut::new("Proxy command", full));
    }
    // `yes` comes over (see `found`). A socket or an environment variable names another
    // agent than the one Komando uses.
    if let Some(forward) = settings.first("forwardagent").filter(|v| !["yes", "no"].iter().any(|w| v.eq_ignore_ascii_case(w))) {
        out.push(LeftOut::new("Agent forwarding", forward));
    }
    if let Some(agent) = settings.first("identityagent").filter(|v| !v.eq_ignore_ascii_case("none") && !["SSH_AUTH_SOCK", "$SSH_AUTH_SOCK"].contains(v)) {
        out.push(LeftOut::new("SSH agent", format!("{agent}: Komando uses the one set in Settings")));
    }
    if settings.is_yes("forwardx11") || settings.is_yes("forwardx11trusted") {
        out.push(LeftOut::new("X11 forwarding", "on"));
    }
    for (key, setting) in [("remotecommand", "Remote command"), ("localcommand", "Local command"), ("setenv", "Environment")] {
        if let Some((_, args)) = settings.values.iter().find(|(k, _)| k == key).filter(|(_, a)| !a.is_empty()) {
            out.push(LeftOut::new(setting, args.join(" ")));
        }
    }
    if let Some(interval) = settings.first("serveraliveinterval").filter(|v| *v != "0") {
        out.push(LeftOut::new("Keep-alive", format!("every {interval} s")));
    }
    if let Some(host_name) = settings.first("hostname").filter(|h| h.trim().is_empty() || expand_host_name(h, "").is_none()) {
        out.push(LeftOut::new("Host name", if host_name.trim().is_empty() { "\"\" (empty)" } else { host_name }));
    }
    if settings.first("user").is_some_and(|u| u.contains('%')) {
        out.push(LeftOut::new("User", settings.first("user").unwrap_or_default()));
    }
    out
}

/// The hosts of an expanded configuration, in file order.
fn found(lines: &[Line]) -> Found {
    let config = Config::new(lines);
    let mut hosts: Vec<FoundHost> = vec![];
    let mut names = HashSet::new();
    let mut notes = vec![];
    for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.key == "host") {
        // `Host ""` names no host.
        let Some(name) = line.args.iter().find(|n| !is_pattern(n) && !n.trim().is_empty()) else { continue };
        if names.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        // A block in a file included from a block that doesn't apply to its name is never read.
        let (settings, read) = Settings::walk(&config, name, Some(i));
        if !read && !config.exhausted() {
            continue;
        }
        names.insert(name.to_ascii_lowercase());
        config.spend(name.len());
        let (address, port, user) = address_of(&settings, name);
        let mut left = left_out(&settings);
        let jump_hosts = match settings.first("proxyjump") {
            None => vec![],
            Some(jumps) => {
                let mut hops_left = vec![];
                match route(&config, jumps, 0, &mut hops_left) {
                    Some(route) => {
                        left.splice(0..0, hops_left);
                        route
                    }
                    None => {
                        left.insert(0, LeftOut::new("Jump host", format!("ProxyJump {jumps}")));
                        vec![]
                    }
                }
            }
        };
        if config.exhausted() {
            notes.push("The hosts from here on were left out because the configuration exceeded Komando's size limit.".into());
            break;
        }
        let (port_forwards, forwards_left) = forwards(&settings);
        left.extend(forwards_left);
        hosts.push(FoundHost {
            name: name.clone(),
            address,
            port,
            user,
            jump_hosts: Some(jump_hosts),
            port_forwards: Some(port_forwards),
            forward_agent: settings.first("forwardagent").and_then(yes_or_no),
            agent_off: settings.first("identityagent").is_some_and(|v| v.eq_ignore_ascii_case("none")),
            left_out: left,
            ..Default::default()
        });
    }
    let unchecked = lines.iter().filter(|l| l.key == "match" && match_criteria(&l.args).is_none()).count();
    if unchecked > 0 {
        let blocks = if unchecked == 1 { "a Match block".to_string() } else { format!("{unchecked} Match blocks") };
        notes.push(format!(
            "The settings in {blocks} aren't imported: they depend on more than the host's name, such as the user, \
             a command or the network, which Komando can't check before connecting."
        ));
    }
    let groups = if hosts.is_empty() {
        vec![]
    } else {
        vec![FoundGroup { name: GROUP.into(), icon: Some("square-terminal".into()), hosts, ..Default::default() }]
    };
    Found { groups, notes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Found {
        let mut lines = vec![];
        expand(text, &mut Includes::new(Path::new("/nonexistent"), None), 0, &mut lines);
        found(&lines)
    }

    fn host<'a>(found: &'a Found, name: &str) -> &'a FoundHost {
        found.groups[0].hosts.iter().find(|h| h.name == name).unwrap_or_else(|| panic!("no host {name}"))
    }

    fn jump(user: Option<&str>, address: &str, port: u16) -> JumpHost {
        JumpHost { address: address.into(), port, user: user.map(Into::into), credential: None }
    }

    #[test]
    fn lines_split_like_ssh_splits_them() {
        let line = |text: &str| parse_line(text).unwrap();
        assert_eq!(line("  HostName web.lan").args, ["web.lan"]);
        assert_eq!(line("Port=2222"), Line { key: "port".into(), args: vec!["2222".into()] });
        assert_eq!(line("User = deploy").args, ["deploy"]);
        assert_eq!(line("IdentityFile \"~/My Keys/id\"  # work").args, ["~/My Keys/id"]);
        assert_eq!(line("LocalForward 5432 db:5432").args, ["5432", "db:5432"]);
        assert!(parse_line("   # a comment").is_none() && parse_line("").is_none());
    }

    #[test]
    fn host_patterns_match_like_ssh() {
        let patterns = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(host_matches(&patterns(&["*.lan"]), "web.lan"));
        assert!(host_matches(&patterns(&["web?"]), "WEB1"));
        assert!(host_matches(&patterns(&["WEB1"]), "web1"));
        assert!(host_matches(&patterns(&["BÜRO"]), "büro"));
        assert!(!host_matches(&patterns(&["WEB1", "*", "!Web?"]), "web1"));
        assert!(!host_matches(&patterns(&["*", "!bastion"]), "bastion"));
        assert!(host_matches(&patterns(&["*", "!bastion"]), "web"));
        assert!(!host_matches(&patterns(&["!bastion"]), "web"), "a negation alone matches nothing");
    }

    #[test]
    fn each_named_host_takes_the_first_value_from_every_block_that_matches() {
        let found = parse(
            "User global\n\
             Host web web.prod\n  HostName %h.atlas.lan\n  Port 2222\n\
             Host *.lan *.prod db\n  User deploy\n\
             Host db\n  HostName 10.0.0.5\n  User postgres\n\
             Host *\n  User fallback\n  Port 22\n",
        );
        let names: Vec<&str> = found.groups[0].hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["web", "db"], "patterns aren't hosts, and a block is one host");
        let web = host(&found, "web");
        assert_eq!((web.address.as_str(), web.port, web.user.as_deref()), ("web.atlas.lan", 2222, Some("global")));
        let db = host(&found, "db");
        assert_eq!((db.address.as_str(), db.port, db.user.as_deref()), ("10.0.0.5", 22, Some("global")));
        assert_eq!(found.groups[0].name, GROUP);
    }

    /// What `Config` leaves out is found by going through every line: the settings and whether
    /// each line is read, as [`Settings::walk`] says them.
    fn walk_every_line(lines: &[Line], name: &str) -> (Settings, Vec<bool>) {
        let mut settings = Settings::default();
        let mut read = Vec::with_capacity(lines.len());
        let (mut gate, mut applies) = (true, true);
        let mut outer: Vec<(bool, bool)> = vec![];
        for line in lines {
            read.push(gate);
            match line.key.as_str() {
                ENTER => {
                    outer.push((gate, applies));
                    gate = gate && applies;
                }
                LEAVE => (gate, applies) = outer.pop().unwrap_or((true, applies)),
                "host" => applies = gate && host_matches(&line.args, name),
                "match" => {
                    applies = gate && {
                        let host_name = usable_host_name(&settings, name).unwrap_or_else(|| name.to_string());
                        match_criteria(&line.args).is_some_and(|criteria| criteria.iter().all(|c| c.holds(name, &host_name)))
                    };
                }
                key if gate && applies && (MULTIPLE.contains(&key) || !settings.values.iter().any(|(k, _)| k == key)) => {
                    settings.values.push((key.to_string(), line.args.clone()));
                }
                _ => {}
            }
        }
        (settings, read)
    }

    #[test]
    fn looking_a_host_up_finds_what_going_through_every_line_does() {
        // Made-up configurations from a fixed sequence: blocks of every kind, included files
        // (nested, and inside blocks that do and don't apply) and the same names over and over.
        let mut seed = 7u64;
        let mut pick = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        const NAMES: [&str; 9] = ["web", "WEB", "db", "db.lan", "büro", "BÜRO", "k8s", "\u{212A}8s", "edge"];
        const PATTERNS: [&str; 5] = ["*", "*.lan", "w?b", "!web", "B*"];
        const MATCHES: [&str; 5] = ["all", "host web*", "originalhost db,edge", "!host 10.0.0.1", "user ops"];
        const SETTINGS: [&str; 7] =
            ["User u", "Port 22", "HostName 10.0.0.", "HostName %h.lan", "IdentityFile ~/k", "ProxyJump edge", "LocalForward 1 a:"];
        let mut found_some = 0;
        for _ in 0..400 {
            let (mut lines, mut depth) = (vec![], 0);
            for n in 0..pick(60) {
                let text = match pick(10) {
                    0 | 1 => format!("Host {} {}", NAMES[pick(NAMES.len())], NAMES[pick(NAMES.len())]),
                    2 => format!("Host {}", NAMES[pick(NAMES.len())]),
                    3 => format!("Host {} {}", PATTERNS[pick(PATTERNS.len())], NAMES[pick(NAMES.len())]),
                    4 => format!("Match {}", MATCHES[pick(MATCHES.len())]),
                    5 if depth < 3 => {
                        depth += 1;
                        lines.push(Line { key: ENTER.into(), args: vec![] });
                        continue;
                    }
                    6 if depth > 0 => {
                        depth -= 1;
                        lines.push(Line { key: LEAVE.into(), args: vec![] });
                        continue;
                    }
                    _ => format!("{}{n}", SETTINGS[pick(SETTINGS.len())]),
                };
                lines.push(parse_line(&text).unwrap());
            }
            lines.extend((0..depth).map(|_| Line { key: LEAVE.into(), args: vec![] }));
            let config = Config::new(&lines);
            for name in NAMES.into_iter().chain(["other", "x.lan", "wab"]) {
                let (expected, read) = walk_every_line(&lines, name);
                assert_eq!(Settings::for_host(&config, name).values, expected.values, "{name} in {lines:?}");
                found_some += expected.values.len();
                for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.key == "host" && l.args.iter().any(|n| n == name)) {
                    assert_eq!(Settings::walk(&config, name, Some(i)).1, read[i], "{name} at {i} ({line:?}) in {lines:?}");
                }
            }
        }
        assert!(found_some > 1000, "the configurations set something");
    }

    #[test]
    fn a_host_named_twice_comes_over_once_with_both_blocks() {
        let found = parse("Host web\n  HostName web.lan\nHost web\n  User ops\n");
        assert_eq!(found.groups[0].hosts.len(), 1);
        assert_eq!(host(&found, "web").user.as_deref(), Some("ops"));
    }

    #[test]
    fn proxy_jumps_become_jump_hosts_looked_up_in_the_file() {
        let found = parse(
            "Host bastion\n  HostName bastion.example.com\n  User jump\n  Port 2200\n\
             Host inner\n  HostName 10.1.0.1\n  ProxyJump bastion\n\
             Host db\n  HostName 10.2.0.5\n  ProxyJump inner,ops@gw.lan:2022\n\
             Host direct\n  ProxyJump none\n\
             Host * !bastion\n  ProxyJump bastion\n",
        );
        assert_eq!(host(&found, "bastion").jump_hosts, Some(vec![]));
        assert_eq!(host(&found, "inner").jump_hosts, Some(vec![jump(Some("jump"), "bastion.example.com", 2200)]));
        assert_eq!(
            host(&found, "db").jump_hosts,
            Some(vec![
                jump(Some("jump"), "bastion.example.com", 2200),
                jump(None, "10.1.0.1", 22),
                jump(Some("ops"), "gw.lan", 2022),
            ])
        );
        assert_eq!(host(&found, "direct").jump_hosts, Some(vec![]));
    }

    #[test]
    fn a_proxy_jump_loop_is_left_out_instead_of_followed() {
        let found = parse("Host a\n  ProxyJump b\nHost b\n  ProxyJump a\n");
        let a = host(&found, "a");
        assert_eq!(a.jump_hosts, Some(vec![]));
        assert_eq!(a.left_out[0], LeftOut::new("Jump host", "ProxyJump b"));
    }

    #[test]
    fn forwards_come_over_and_what_cannot_is_listed() {
        let found = parse(
            "Host web\n\
             LocalForward 5432 db.internal:5432\n\
             LocalForward *:8080 [fd00::5]:80\n\
             LocalForward 10.0.0.2:9000 localhost:9000\n\
             RemoteForward 8022 localhost:22\n\
             RemoteForward 1080\n\
             DynamicForward localhost:1081\n\
             LocalForward /tmp/sock db:5432\n\
             LocalForward /run/5432 db:5432\n\
             LocalForward 6000 /var/run/x.sock\n",
        );
        let web = host(&found, "web");
        assert_eq!(
            web.port_forwards,
            Some(vec![
                PortForward::local(5432, "db.internal", 5432),
                PortForward { open_to_network: true, ..PortForward::local(8080, "fd00::5", 80) },
                PortForward::local(9000, "localhost", 9000),
                PortForward::remote(8022, "localhost", 22),
                PortForward::socks(1081),
            ])
        );
        assert_eq!(
            web.left_out,
            [
                LeftOut::new("Listen address", "10.0.0.2 for 9000 → localhost:9000: only loopback for now"),
                LeftOut::new("Port forwarding", "LocalForward /tmp/sock db:5432"),
                LeftOut::new("Port forwarding", "LocalForward /run/5432 db:5432"),
                LeftOut::new("Port forwarding", "LocalForward 6000 /var/run/x.sock"),
                LeftOut::new("Port forwarding", "RemoteForward 1080 (a SOCKS proxy on the server)"),
            ]
        );
        let gateway = parse("Host web\n  GatewayPorts yes\n  LocalForward 3000 localhost:3000\n  RemoteForward 3001 localhost:3001\n");
        let forwards = host(&gateway, "web").port_forwards.clone().unwrap();
        assert!(forwards[0].open_to_network && !forwards[1].open_to_network);
    }

    #[test]
    fn clear_all_forwardings_leaves_the_forwards_out_and_the_first_value_decides() {
        let found = parse(
            "Host web\n  ClearAllForwardings yes\n  LocalForward 5432 db:5432\n\
             Host db\n  ClearAllForwardings no\n  DynamicForward 1080\n\
             Host *\n  ClearAllForwardings yes\n  RemoteForward 9000 localhost:9000\n",
        );
        let web = host(&found, "web");
        assert_eq!(web.port_forwards.as_deref(), Some(&[][..]));
        assert!(web.left_out.iter().all(|l| l.setting != "Port forwarding"));
        let db = host(&found, "db");
        assert_eq!(db.port_forwards.as_deref().map(<[_]>::len), Some(2), "db's own `no` comes first");
    }

    #[test]
    fn keys_and_other_settings_stay_in_the_file_and_are_listed() {
        let found = parse(
            "Host web\n  IdentityFile ~/.ssh/id_work\n  ForwardAgent yes\n  ProxyCommand nc -X 5 -x proxy:1080 %h %p\n  ServerAliveInterval 30\n\
             Host *\n  IdentityFile ~/.ssh/id_ed25519\n  ForwardX11 no\n",
        );
        assert_eq!(
            host(&found, "web").left_out,
            [
                LeftOut::new("Private keys", "id_work and id_ed25519"),
                LeftOut::new("Proxy command", "nc -X 5 -x proxy:1080 %h %p"),
                LeftOut::new("Keep-alive", "every 30 s"),
            ]
        );
    }

    #[test]
    fn agent_forwarding_and_turning_the_agent_off_come_over() {
        let found = parse(
            "Host web
  ForwardAgent yes
Host db
  IdentityAgent none
Host other
  ForwardAgent $MY_AGENT
  IdentityAgent ~/.1password/agent.sock
Host bastion
  ForwardAgent no
",
        );
        let web = host(&found, "web");
        assert!(web.forward_agent == Some(true) && !web.agent_off);
        assert_eq!(web.left_out, []);
        let db = host(&found, "db");
        assert!(db.forward_agent.is_none() && db.agent_off);
        let other = host(&found, "other");
        assert!(other.forward_agent.is_none() && !other.agent_off);
        // Said off, not just left unsaid.
        assert_eq!(host(&found, "bastion").forward_agent, Some(false));
        assert_eq!(
            other.left_out,
            [
                LeftOut::new("Agent forwarding", "$MY_AGENT"),
                LeftOut::new("SSH agent", "~/.1password/agent.sock: Komando uses the one set in Settings"),
            ]
        );
    }

    #[test]
    fn match_blocks_on_the_name_apply_and_others_are_noted() {
        let found = parse(
            "Host web\n  HostName %h.lan\nHost db\n  HostName %h.lan\n\
             Match host *.lan !originalhost db\n  User deploy\n\
             Match originalhost db\n  Port 5433\n\
             Match user root\n  Port 2222\n\
             Match exec \"test -f /tmp/x\" host *.lan\n  User exec\n\
             Match all\n  User fallback\n",
        );
        let web = host(&found, "web");
        assert_eq!((web.user.as_deref(), web.port), (Some("deploy"), 22), "host matches the host name found so far");
        let db = host(&found, "db");
        assert_eq!((db.user.as_deref(), db.port), (Some("fallback"), 5433));
        assert_eq!(
            found.notes,
            ["The settings in 2 Match blocks aren't imported: they depend on more than the host's name, such as the user, a \
              command or the network, which Komando can't check before connecting."]
        );
    }

    #[test]
    fn host_names_expand_their_tokens_like_ssh() {
        assert_eq!(expand_host_name("%h.atlas.lan", "web").as_deref(), Some("web.atlas.lan"));
        assert_eq!(expand_host_name("%%h", "web").as_deref(), Some("%h"));
        assert_eq!(expand_host_name("100%%", "web").as_deref(), Some("100%"));
        assert_eq!(expand_host_name("%r.lan", "web"), None);
        let found = parse("Host web\n  HostName %r.lan\n");
        let web = host(&found, "web");
        assert_eq!(web.address, "web", "not a made-up address");
        assert_eq!(web.left_out, [LeftOut::new("Host name", "%r.lan")]);
    }

    #[test]
    fn a_jump_hosts_own_key_and_proxy_are_listed_with_the_host_that_uses_it() {
        let found = parse(
            "Host bastion\n  HostName b.example.com\n  IdentityFile ~/.ssh/bastion_key\n  ProxyCommand corkscrew proxy 8080 %h %p\n\
             Host db\n  ProxyJump bastion\n  IdentityFile ~/.ssh/db_key\n",
        );
        assert_eq!(
            host(&found, "db").left_out,
            [
                LeftOut::new("Private key of jump host bastion", "bastion_key"),
                LeftOut::new("Proxy command of jump host bastion", "corkscrew proxy 8080 %h %p"),
                LeftOut::new("Private key", "db_key"),
            ]
        );
    }

    #[test]
    fn includes_are_followed_with_wildcards_and_hand_the_block_back() {
        let dir = std::env::temp_dir().join(format!("komando-ssh-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config.d")).unwrap();
        std::fs::write(dir.join("config.d/20-db"), "Host db\n  HostName 10.0.0.5\n").unwrap();
        std::fs::write(dir.join("config.d/10-web"), "Host web\n  HostName web.lan\n").unwrap();
        std::fs::write(dir.join("config.d/notes.txt.bak"), "Host ignored\n").unwrap();
        std::fs::write(dir.join("config.d/.10-web.swp"), "Host swap\n").unwrap();
        std::fs::write(dir.join("extra"), "User from-extra\n").unwrap();
        let config = "Host bastion\n  Include extra\n  Port 2200\nHost *\nInclude config.d/??-* config.d/*web*\nHost *\n  User everyone\n";
        let mut lines = vec![];
        expand(config, &mut Includes::new(&dir, None), 0, &mut lines);
        let found = found(&lines);
        let names: Vec<&str> = found.groups[0].hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["bastion", "web", "db"], "included files in name order");
        let bastion = host(&found, "bastion");
        assert_eq!((bastion.port, bastion.user.as_deref()), (2200, Some("from-extra")), "the block goes on after its Include");
        assert_eq!(host(&found, "db").user.as_deref(), Some("everyone"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imported_hosts_connect_the_way_ssh_would() {
        let found = parse(
            "Host bastion\n  HostName bastion.example.com\n  User jump\n\
             Host db\n  HostName 10.0.0.5\n  User postgres\n  ProxyJump bastion\n  LocalForward 5432 localhost:5432\n",
        );
        let mut library = crate::model::Library::default();
        let plan = super::super::plan(&found, &library);
        let picked: Vec<Vec<bool>> = found.groups.iter().map(|g| vec![true; g.hosts.len()]).collect();
        super::super::apply(&found, &plan, &picked, &mut library);
        let project = &library.projects[0];
        assert_eq!(project.name, GROUP);
        let db = library.hosts.iter().find(|h| h.name == "db").unwrap();
        let resolved = library.resolve(&project.id, &db.id).unwrap();
        assert_eq!((resolved.address.as_str(), resolved.user.as_deref()), ("10.0.0.5", Some("postgres")));
        assert_eq!(resolved.jump_hosts.into_iter().map(|r| r.jump).collect::<Vec<_>>(), [jump(Some("jump"), "bastion.example.com", 22)]);
        assert_eq!(resolved.port_forwards, [PortForward::local(5432, "localhost", 5432)]);
        // Importing again finds both already there.
        let again = super::super::plan(&found, &library);
        assert!(again.groups[0].hosts.iter().all(|d| d.is_duplicate()));
    }

    #[test]
    fn a_nested_include_keeps_its_settings_in_the_block_it_sits_in() {
        let dir = std::env::temp_dir().join(format!("komando-ssh-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // inc1 sits in web's block and includes inc2 before its own line: that line is still web's.
        std::fs::write(dir.join("inc1"), "Include inc2\nUser from-inc1\n").unwrap();
        std::fs::write(dir.join("inc2"), "Port 2200\n").unwrap();
        // A file that opens a block of its own hands web's block back when it ends, and as it is
        // only read for web, its other host is never reached.
        std::fs::write(dir.join("inc3"), "Host other\n  HostName other.lan\n").unwrap();
        let config = "Host web\n  Include inc1\n  Include inc3\n  HostName web.lan\nHost db\n  HostName 10.0.0.5\n";
        let mut lines = vec![];
        expand(config, &mut Includes::new(&dir, None), 0, &mut lines);
        let found = found(&lines);
        let web = host(&found, "web");
        assert_eq!((web.address.as_str(), web.port, web.user.as_deref()), ("web.lan", 2200, Some("from-inc1")));
        let db = host(&found, "db");
        assert_eq!((db.port, db.user.as_deref()), (22, None), "web's included settings don't reach db");
        assert!(found.groups[0].hosts.iter().all(|h| h.name != "other"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_include_in_a_block_counts_only_for_the_hosts_the_block_applies_to() {
        let dir = std::env::temp_dir().join(format!("komando-ssh-gated-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Read only for web: its `Host db` block and the file it includes never reach db.
        std::fs::write(dir.join("web.conf"), "Host db\n  User from-web-include\n  Port 2200\nHost *\nInclude deeper\n").unwrap();
        std::fs::write(dir.join("deeper"), "Host *\n  HostName deeper.lan\n").unwrap();
        let config = "Host web\n  Include web.conf\nHost web db\n  User fallback\nHost db\n  HostName db.lan\n";
        let mut lines = vec![];
        expand(config, &mut Includes::new(&dir, None), 0, &mut lines);
        let found = found(&lines);
        let db = host(&found, "db");
        assert_eq!((db.address.as_str(), db.port, db.user.as_deref()), ("db.lan", 22, Some("fallback")));
        let web = host(&found, "web");
        assert_eq!((web.address.as_str(), web.user.as_deref()), ("deeper.lan", Some("fallback")), "web reads both files");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_included_file_hands_the_block_back_before_the_next() {
        let dir = std::env::temp_dir().join(format!("komando-ssh-each-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.conf"), "Host other\n  HostName other.lan\n").unwrap();
        // Read in web's block again, after a.conf's `Host other` ends with a.conf.
        std::fs::write(dir.join("b.conf"), "User from-b\n").unwrap();
        let config = "Host web other\n  Include *.conf\n  HostName web.lan\n";
        let mut lines = vec![];
        expand(config, &mut Includes::new(&dir, None), 0, &mut lines);
        let found = found(&lines);
        let web = host(&found, "web");
        assert_eq!((web.address.as_str(), web.user.as_deref()), ("web.lan", Some("from-b")));
        let other = host(&found, "other");
        assert_eq!((other.address.as_str(), other.user.as_deref()), ("other.lan", Some("from-b")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_without_named_hosts_has_nothing_to_import() {
        assert!(parse("Host *\n  User me\n").groups.is_empty());
        assert!(parse("").groups.is_empty());
    }

    /// Found by fuzzing (`fuzz_ssh_configs`): `HostName ""` gave the host an empty address, so it
    /// was added and could never connect. Like a `HostName` with a token `ssh` doesn't take, the
    /// host keeps its name as its address and the `HostName` is listed as left out, also for a
    /// Jump Host.
    #[test]
    fn an_empty_host_name_is_not_imported_as_an_address() {
        let found = parse("Host b\n  HostName \"\"\nHost web\n  HostName \" \"\n  ProxyJump b\n");
        let b = host(&found, "b");
        assert_eq!(b.address, "b");
        assert_eq!(b.left_out, [LeftOut::new("Host name", "\"\" (empty)")]);
        let web = host(&found, "web");
        assert_eq!(web.address, "web");
        assert_eq!(web.jump_hosts.as_deref(), Some(&[jump(None, "b", 22)][..]));
        assert!(web.left_out.contains(&LeftOut::new("Host name of jump host b", "\"\" (empty)")), "{:?}", web.left_out);
        // An empty name names no host: the block's next name does, if it has one.
        assert!(parse("Host \"\"\n  HostName x.lan\n").groups.is_empty());
        assert_eq!(host(&parse("Host \"\" real\n"), "real").address, "real");
    }

    /// Found by fuzzing (`fuzz_ssh_configs`): files that include each other were read again at
    /// every level up to `MAX_DEPTH`, so the lines grew as (includes)^16: 524,284 lines from
    /// this 4-line file, and with three Includes Komando froze (the import runs on the UI
    /// thread) and filled its memory. An Include back to a file on the way is now left out
    /// with a note, as `ssh` refuses it. So is one of something that isn't a file.
    #[test]
    fn includes_that_loop_are_left_out() {
        let dir = std::env::temp_dir().join(format!("komando-ssh-loop-{}", crate::model::new_id()));
        std::fs::create_dir_all(dir.join("conf.d")).unwrap();
        let config = "Include config\nInclude a\nInclude a\nInclude conf.d\nHost web\n  HostName web.lan\n";
        std::fs::write(dir.join("config"), config).unwrap();
        // a and b include each other, twice each.
        std::fs::write(dir.join("a"), "Include b\nInclude b\nHost a\n  HostName a.lan\n").unwrap();
        std::fs::write(dir.join("b"), "Include a\nInclude a\nHost b\n  HostName b.lan\n").unwrap();
        let mut includes = Includes::new(&dir, None);
        includes.chain.push(identity(&dir.join("config")));
        let mut lines = vec![];
        let started = std::time::Instant::now();
        expand(config, &mut includes, 0, &mut lines);
        let mut found = found(&lines);
        found.notes.extend(includes.notes());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "took {:?}", started.elapsed());
        assert!(lines.len() < 50, "{} lines from three short files", lines.len());
        let names: Vec<&str> = found.groups[0].hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["b", "a", "web"]);
        // config's Include of itself and b's of a loop back; a's of b doesn't.
        let path = |name: &str| dir.join(name).display().to_string();
        assert_eq!(
            found.notes,
            [
                format!(
                    "Include {} and Include {} are left out: they loop back to a file that includes them, which ssh refuses too.",
                    path("config"),
                    path("a")
                ),
                format!("Include {} is left out: it isn't a file.", path("conf.d")),
            ]
        );
    }

    /// An Include of a device would never finish reading (`/dev/zero` is endless, valid text).
    #[cfg(unix)]
    #[test]
    fn an_include_of_a_device_is_not_read() {
        let mut includes = Includes::new(Path::new("/nonexistent"), None);
        let mut lines = vec![];
        expand("Include /dev/zero /dev/null\nHost web\n  HostName web.lan\n", &mut includes, 0, &mut lines);
        assert_eq!(found(&lines).groups[0].hosts[0].address, "web.lan");
        assert_eq!(includes.not_files, [PathBuf::from("/dev/zero"), PathBuf::from("/dev/null")]);
    }

    #[test]
    fn unc_traversal_and_dag_include_bombs_are_blocked() {
        assert!(!is_safe_include_pattern(r"\\attacker.example\share\cfg"));
        assert!(!is_safe_include_pattern("//attacker.example/share/cfg"));
        assert!(!is_safe_include_pattern("../secret"));
        assert!(!is_safe_include_pattern("sub/../../secret"));
        assert!(is_safe_include_pattern("conf.d/*.conf"));

        // A diamond DAG of 10 levels (4^10 = 1,048,576 paths) must stop at MAX_INCLUDE_READS.
        let dir = std::env::temp_dir().join(format!("komando-ssh-dag-{}", crate::model::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..10 {
            let next = format!("f{}", i + 1);
            std::fs::write(dir.join(format!("f{i}")), format!("Include {next} {next} {next} {next}\n")).unwrap();
        }
        std::fs::write(dir.join("f10"), "Host leaf\n  HostName leaf.lan\n").unwrap();
        let found = read(&dir.join("f0")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.notes.iter().any(|n| n.contains("size limit")), "{:?}", found.notes);
    }

    #[cfg(unix)]
    #[test]
    fn a_wildcard_include_reads_linked_files() {
        let dir = std::env::temp_dir().join(format!("komando-ssh-links-{}", crate::model::new_id()));
        for folder in ["config.d/folder", "dotfiles"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("config"), "Include config.d/*\n").unwrap();
        std::fs::write(dir.join("config.d/plain"), "Host plain\n").unwrap();
        std::fs::write(dir.join("dotfiles/work"), "Host linked\n").unwrap();
        std::os::unix::fs::symlink(dir.join("dotfiles/work"), dir.join("config.d/work")).unwrap();
        // A link to nothing and one to a folder aren't files to read.
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("config.d/broken")).unwrap();
        std::os::unix::fs::symlink(dir.join("dotfiles"), dir.join("config.d/linked-folder")).unwrap();
        let found = read(&dir.join("config"));
        let _ = std::fs::remove_dir_all(&dir);
        let found = found.unwrap();
        let names: Vec<&str> = found.groups.iter().flat_map(|g| &g.hosts).map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["plain", "linked"]);
        assert!(found.notes.is_empty(), "{:?}", found.notes);
    }

    /// Security regression: a `Host *` with thousands of forwards, for thousands of hosts, came to
    /// gigabytes from a file of a few hundred KB.
    #[test]
    fn a_config_that_comes_to_far_more_for_its_hosts_is_cut_short() {
        let hosts: String = (0..3000).map(|i| format!("Host h{i}
  HostName h{i}.lan
")).collect();
        let forwards: String = (0..3000).map(|i| format!("  LocalForward {} db:1
", 1024 + i)).collect();
        let cut = parse(&format!("{hosts}Host *
{forwards}"));
        let kept = cut.groups[0].hosts.len();
        assert!(kept > 0 && kept < 1000, "{kept}");
        assert!(cut.groups[0].hosts.iter().all(|h| h.port_forwards.as_ref().unwrap().len() == 3000), "none half read");
        assert!(cut.notes.iter().any(|n| n.contains("size limit")), "{:?}", cut.notes);
        // A way through a million hops, each looked up in the file.
        let hops = vec!["a"; 1_000_000].join(",");
        let cut = parse(&format!("Host web
  ProxyJump {hops}
Host *
{forwards}"));
        assert!(cut.groups.is_empty() && cut.notes.iter().any(|n| n.contains("size limit")), "{:?}", cut.notes);

        // A very large one that someone may have.
        let patterns: String = (0..100).map(|i| format!("Host *.site{i}.lan
  User ops{i}
  ProxyJump gw{i}
")).collect();
        let whole = parse(&format!("{hosts}{patterns}Host *
  LocalForward 8080 db:5432
"));
        assert_eq!((whole.groups[0].hosts.len(), whole.notes.len()), (3000, 0));
    }

    /// Fuzzed: SSH configs with their Includes, in a folder of their own. Paths stay relative
    /// to it, so no other file on this computer is read.
    #[test]
    fn fuzz_ssh_configs() {
        let seed = b"Host bastion\n  HostName bastion.example.com\n  Port 2222\n  User ops\n  IdentityFile ~/.ssh/id_ed25519\n\
            Host web db *.lan !old.lan\n  ProxyJump ops@bastion:2222,[fe80::1]:22\n  LocalForward 8080 db.lan:5432\n  RemoteForward [::1]:9000 localhost:3000\n  DynamicForward *:1080\n  GatewayPorts yes\n\
            Match host web exec true\n  User web\n\
            Host %h-alias\n  HostName %h.example.com\n\
            Include extra\nHost *\n  User everyone\n";
        let dictionary: &[&[u8]] = &[
            b"\nHost ", b"\nMatch ", b"\n  HostName ", b"\n  ProxyJump ", b"\n  ProxyCommand ", b"\n  LocalForward ", b"\n  RemoteForward ",
            b"\n  DynamicForward ", b"\nInclude extra\n", b"\nInclude config\n", b"\nInclude c*\n", b"\nInclude e* e?tra\n", b"=", b"\"", b"%h", b"%%", b"%",
            b"!", b"*", b"?", b"[", b"]", b":", b"@", b",", b"none", b"ssh://", b"\t", b"#",
        ];
        let dir = std::env::temp_dir().join(format!("komando-fuzz-ssh-{}", crate::model::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("extra"), "Host extra\n  HostName extra.lan\n  ProxyJump web\nInclude config\nInclude e*\n").unwrap();
        let base = dir.clone();
        crate::fuzz::run("ssh configs", &[seed], dictionary, move |input| {
            let text = crate::fuzz::text(input);
            if text.contains(['/', '\\', '~']) {
                return;
            }
            std::fs::write(base.join("config"), text.as_bytes()).unwrap();
            let mut includes = Includes::new(&base, None);
            includes.chain.push(identity(&base.join("config")));
            let mut lines = vec![];
            expand(&text, &mut includes, 0, &mut lines);
            let found = found(&lines);
            for host in found.groups.iter().flat_map(|g| &g.hosts) {
                assert!(host.port != 0, "{} has port 0", host.name);
                assert!(!host.address.trim().is_empty(), "{} has no address", host.name);
            }
            crate::fuzz::check_import(&found);
        });
        let _ = std::fs::remove_dir_all(dir);
    }
}
