//! Updates from GitHub releases.
//!
//! Komando asks GitHub for the latest release of the public repository, compares its tag
//! (`vX.Y.Z`) with the running version and, on request, downloads and installs it:
//!
//! - A portable `komando.exe` in a folder the user can write to is replaced in place. Windows
//!   lets a running program's file be renamed, so the old one moves aside as `komando.exe.old`
//!   (deleted at the next start) and the new one takes its name. A restart finishes it.
//! - An installed Komando is updated by running the new MSI, which replaces the old version.
//!   Installed for all users it is under Program Files (administrator rights to change);
//!   installed for one user it is in a folder the user can write to, so the installer leaves
//!   a marker file next to the program (`MSI_MARKER`) to tell it apart from a portable copy.
//!
//! - Linux and macOS have no in-place update yet. Once that platform's own download (the
//!   `.tar.gz` or `.dmg`) is attached to the release, the update button opens the release page.
//!
//! Downloads are checked against the size and SHA-256 digest GitHub reports for the asset
//! before anything is replaced. An asset GitHub lists no SHA-256 digest for is not downloaded.
//!
//! The digest only shows the file is the one GitHub holds. What shows it is a Komando release
//! is its minisign signature, `<file>.minisig`, made with the release key
//! (`packaging/release-key.pub`) whose secret half never goes to GitHub
//! (`packaging/sign-release.sh`). Someone who takes over the repository or its workflows can
//! replace the files but can't sign them, so the update is refused. The signature also names
//! the file it was made for, so a signed file from another release or platform can't stand in
//! for this one. The EXE and MSI are offered as an update only once their signatures are
//! attached.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The public repository releases come from.
pub const REPO: &str = "R4cc/komando";
/// The running version, from Cargo.toml.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

const USER_AGENT: &str = concat!("Komando/", env!("CARGO_PKG_VERSION"));

/// A version as `(major, minor, patch)`.
pub type Version = (u64, u64, u64);

/// `"v0.1.12"` or `"0.1.12"` → `(0, 1, 12)`.
pub fn parse_version(text: &str) -> Option<Version> {
    let mut parts = text.trim().trim_start_matches('v').split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    // Ignore anything after the patch number ("0.2.0-beta").
    let patch: String = parts.next()?.chars().take_while(|c| c.is_ascii_digit()).collect();
    Some((major, minor, patch.parse().ok()?))
}

/// The running version. In debug builds, `KOMANDO_PRETEND_VERSION=0.0.1` makes Komando treat
/// itself as older, to try the update flow against a real release.
pub fn current_version_text() -> String {
    #[cfg(debug_assertions)]
    if let Ok(version) = std::env::var("KOMANDO_PRETEND_VERSION")
        && parse_version(&version).is_some()
    {
        return version.trim().trim_start_matches('v').to_owned();
    }
    CURRENT.to_owned()
}

/// `"v1.0.0-rc2"` → `Some(2)`. `None` for a final version or any other suffix.
fn release_candidate(text: &str) -> Option<u64> {
    let text = text.trim().trim_start_matches('v');
    let text = text.split_once('+').map_or(text, |(version, _)| version);
    let number = text.split_once('-')?.1.strip_prefix("rc")?;
    if number.starts_with('0') || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

/// Where `text` sorts among the versions sharing its number: release candidates in order, then
/// the final version. Any other suffix ("-beta", "-dev") sorts first.
fn prerelease_rank(text: &str) -> u64 {
    let text = text.trim().trim_start_matches('v');
    let text = text.split_once('+').map_or(text, |(version, _)| version);
    match release_candidate(text) {
        Some(candidate) => candidate,
        None if text.contains('-') => 0,
        None => u64::MAX,
    }
}

/// Whether the release tagged `tag` (version `version`) is newer than the running `current`.
fn release_is_newer(version: Version, tag: &str, current: &str) -> bool {
    let current_version = parse_version(current).expect("valid current version");
    (version, prerelease_rank(tag)) > (current_version, prerelease_rank(current))
}

/// A file attached to a release.
#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
    /// `"sha256:<hex>"`, listed by GitHub for assets uploaded since mid-2025.
    #[serde(default)]
    pub digest: Option<String>,
    /// Its minisign signature, `<name>.minisig`, attached to the same release. Filled in for
    /// the files Komando installs itself (the EXE and MSI).
    #[serde(skip)]
    pub signature: Option<Box<Asset>>,
}

#[derive(Debug, Clone)]
pub struct Release {
    pub version: Version,
    /// `N` of a `-rcN` tag.
    pub candidate: Option<u64>,
    pub tag: String,
    /// The release page, for "What's new".
    pub url: String,
    /// Release notes as published on GitHub. Displayed as plain text in the update tooltip.
    pub notes: String,
    /// The portable program.
    pub exe: Option<Asset>,
    /// The installer.
    pub msi: Option<Asset>,
    /// The Linux tarball, `Komando-<version>-linux-x86_64.tar.gz`.
    pub tarball: Option<Asset>,
    /// The macOS disk image, `Komando-<version>-macos-arm64.dmg`.
    pub dmg: Option<Asset>,
}

impl Release {
    pub fn is_newer(&self) -> bool {
        release_is_newer(self.version, &self.tag, &current_version_text())
    }

    /// A published release may still be building. Only offer an update once this copy's
    /// download is attached. Linux and macOS are offered only with their own file, since
    /// the platform builds run in parallel and can fail independently.
    pub fn is_available_for(&self, kind: &InstallKind) -> bool {
        self.is_newer() && self.asset_for(kind).is_some()
    }

    /// The same download is used when checking availability and when installing.
    pub fn asset_for(&self, kind: &InstallKind) -> Option<&Asset> {
        match kind {
            // Installed without the user looking at it, so only once it can be checked.
            InstallKind::Portable { .. } => self.exe.as_ref().filter(|asset| asset.is_signed()),
            InstallKind::Installer { .. } => self.msi.as_ref().filter(|asset| asset.is_signed()),
            InstallKind::Unsupported => self.manual_download(std::env::consts::OS, std::env::consts::ARCH),
        }
        .filter(|asset| asset.is_ready())
    }

    /// The download for `os` and `arch` (`std::env::consts`) when Komando can't install it
    /// itself. Releases build Linux for x86-64 and macOS for Apple Silicon only; a copy built
    /// for anything else (an ARM Linux PC) has no file to update to. Windows has no such file:
    /// its installs use the EXE or MSI above.
    fn manual_download(&self, os: &str, arch: &str) -> Option<&Asset> {
        match (os, arch) {
            ("linux", "x86_64") => self.tarball.as_ref().filter(|asset| asset.is_signed()),
            ("macos", "aarch64") => self.dmg.as_ref().filter(|asset| asset.is_signed()),
            _ => None,
        }
        .filter(|asset| asset.is_ready())
    }

    pub fn version_text(&self) -> String {
        let (a, b, c) = self.version;
        match self.candidate {
            Some(candidate) => format!("{a}.{b}.{c}-rc{candidate}"),
            None => format!("{a}.{b}.{c}"),
        }
    }

    /// A few bounded, plain-text highlights for the sidebar tooltip. Wrapped Markdown
    /// bullets are joined; headings and GitHub's comparison-link preamble are omitted.
    pub fn highlights(&self) -> Vec<String> {
        let mut bullets: Vec<String> = Vec::new();
        let mut in_bullet = false;
        for line in self.notes.lines() {
            let line = line.trim();
            if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or_else(|| line.strip_prefix("+ ")) {
                bullets.push(item.to_string());
                in_bullet = true;
            } else if line.is_empty() || line.starts_with('#') {
                in_bullet = false;
            } else if in_bullet && let Some(last) = bullets.last_mut() {
                last.push(' ');
                last.push_str(line);
            }
        }
        // Some releases have prose instead of a list.
        if bullets.is_empty() {
            bullets.extend(self.notes.lines().map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('#')).take(2).map(str::to_owned));
        }
        static LINKS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let links = LINKS.get_or_init(|| regex::Regex::new(r"\[([^\]]+)\]\([^)]+\)").unwrap());
        bullets
            .into_iter()
            .take(3)
            .map(|text| {
                let text = links.replace_all(&text, "$1").replace(['`', '*'], "");
                let mut chars = text.chars().filter(|c| !c.is_control());
                let mut short: String = chars.by_ref().take(180).collect();
                if chars.next().is_some() {
                    short.push('…');
                }
                short
            })
            .collect()
    }
}

impl Asset {
    fn is_ready(&self) -> bool {
        self.size > 0 && !self.browser_download_url.trim().is_empty()
    }

    fn is_signed(&self) -> bool {
        self.signature.as_deref().is_some_and(Asset::is_ready)
    }
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

fn builder() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(30)).user_agent(USER_AGENT)
}

/// An agent for `url`. Proxy: `ALL_PROXY`/`HTTPS_PROXY`/`HTTP_PROXY` (ureq reads them), else
/// the Windows per-user proxy. `windows_store` trusts the Windows certificate store (Schannel,
/// so a TLS-inspecting proxy's root CA works) instead of the bundled web roots. PAC/WPAD
/// auto-configuration is not supported.
fn agent_for(url: &str, windows_store: bool) -> ureq::Agent {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut builder = builder();
    #[cfg(windows)]
    {
        if windows_store && let Ok(connector) = ureq::native_tls::TlsConnector::new() {
            builder = builder.tls_connector(Arc::new(connector));
        }
        if !env_proxy_set()
            && let Some(proxy) = system_proxy::for_url(url).and_then(|p| ureq::Proxy::new(p).ok())
        {
            builder = builder.proxy(proxy);
        }
    }
    let _ = (url, windows_store);
    // Never fall back to plain HTTP, not even through a redirect. (Tests serve downloads from
    // a plain local server.)
    builder.https_only(!cfg!(test)).build()
}

#[cfg(windows)]
fn env_proxy_set() -> bool {
    ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
}

/// GET `url`. Tries the Windows certificate store first, then the bundled web roots, so an
/// unusable store never makes things worse. Status errors are final; only transport errors retry.
#[allow(clippy::result_large_err)] // ureq::Error is ureq's own type.
fn get(url: &str, accept: Option<&str>) -> Result<ureq::Response, ureq::Error> {
    with_store_fallback(url, |agent| {
        let mut request = agent.get(url);
        if let Some(accept) = accept {
            request = request.set("Accept", accept);
        }
        request.call()
    })
}

/// POST a JSON `body` to `url` with extra `headers`, through the same proxy and certificate
/// handling as `get`. Used by the usage ping (`crate::usage`).
#[allow(clippy::result_large_err)] // ureq::Error is ureq's own type.
pub(crate) fn post_json(url: &str, headers: &[(&str, &str)], body: &str) -> Result<ureq::Response, ureq::Error> {
    with_store_fallback(url, |agent| {
        let mut request = agent.post(url).set("Content-Type", "application/json");
        for (name, value) in headers {
            request = request.set(name, value);
        }
        request.send_string(body)
    })
}

/// Make `request` with the Windows certificate store, then again with the bundled web roots
/// after a transport error there.
#[allow(clippy::result_large_err)] // ureq::Error is ureq's own type.
fn with_store_fallback(url: &str, request: impl Fn(ureq::Agent) -> Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, ureq::Error> {
    match request(agent_for(url, true)) {
        Err(ureq::Error::Transport(first)) if cfg!(windows) => {
            log::debug!("Request to {url} failed with the Windows certificate store: {first}");
            request(agent_for(url, false)).map_err(|err| match err {
                // Report the first failure; it is the one the user's setup produces.
                ureq::Error::Transport(_) => ureq::Error::Transport(first),
                other => other,
            })
        }
        other => other,
    }
}

/// The Windows per-user proxy (Internet Settings), read directly from the registry.
#[cfg(windows)]
mod system_proxy {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::{PCWSTR, w};

    const SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");

    fn query_dword(name: PCWSTR) -> Option<u32> {
        let mut value = 0u32;
        let mut bytes = std::mem::size_of::<u32>() as u32;
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                SUBKEY,
                name,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut bytes),
            )
        };
        read.is_ok().then_some(value)
    }

    fn query_string(name: PCWSTR) -> Option<String> {
        let mut bytes = 0u32;
        let probe = unsafe { RegGetValueW(HKEY_CURRENT_USER, SUBKEY, name, RRF_RT_REG_SZ, None, None, Some(&mut bytes)) };
        if probe.is_err() || !(2..=64 * 1024).contains(&bytes) {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                SUBKEY,
                name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if read.is_err() {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    /// The proxy URL for `url`, or `None` when the proxy is off, absent or bypassed.
    pub fn for_url(url: &str) -> Option<String> {
        if query_dword(w!("ProxyEnable"))? == 0 {
            return None;
        }
        let server = query_string(w!("ProxyServer"))?;
        let host = url.split("://").nth(1)?.split(['/', ':']).next()?;
        if let Some(over) = query_string(w!("ProxyOverride"))
            && super::bypassed(host, &over)
        {
            return None;
        }
        super::proxy_for_scheme(&server, url.starts_with("https://"))
    }
}

/// The proxy URL out of a `ProxyServer` value: `host:port` for all protocols, or
/// `http=host:port;https=host:port;socks=...`.
#[cfg(any(windows, test))]
fn proxy_for_scheme(server: &str, https: bool) -> Option<String> {
    let server = server.trim();
    let with_scheme = |addr: &str, default: &str| {
        let addr = addr.trim();
        if addr.is_empty() { None } else if addr.contains("://") { Some(addr.to_string()) } else { Some(format!("{default}://{addr}")) }
    };
    if !server.contains('=') {
        return with_scheme(server, "http");
    }
    let find = |key: &str| {
        server.split(';').find_map(|entry| {
            let (name, addr) = entry.split_once('=')?;
            name.trim().eq_ignore_ascii_case(key).then(|| addr.to_string())
        })
    };
    let wanted = if https { "https" } else { "http" };
    // Windows lists http/https proxies as HTTP proxies; fall back to the other, never to SOCKS.
    find(wanted).or_else(|| find(if https { "http" } else { "https" })).and_then(|addr| with_scheme(&addr, "http"))
}

/// Whether `host` matches a `ProxyOverride` list (`;`-separated, `*` wildcards, `<local>`).
#[cfg(any(windows, test))]
fn bypassed(host: &str, over: &str) -> bool {
    let host = host.to_ascii_lowercase();
    over.split(';').map(|p| p.trim().to_ascii_lowercase()).filter(|p| !p.is_empty()).any(|pattern| {
        if pattern == "<local>" {
            return !host.contains('.');
        }
        crate::text::wildcard(&pattern, &host)
    })
}

/// The latest published release. Blocking: call it off the UI thread.
pub fn fetch_latest() -> Result<Release> {
    // Logged here so the silent startup check leaves a trace too.
    fetch_latest_inner().inspect_err(|err| log::warn!("Update check failed: {err:#}"))
}

fn fetch_latest_inner() -> Result<Release> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let response = get(&url, Some("application/vnd.github+json")).map_err(|err| match err {
            ureq::Error::Status(404, _) => anyhow!("No release has been published yet."),
            ureq::Error::Status(403 | 429, _) => {
                anyhow!("GitHub limits how often it can be asked. Try again in a few minutes.")
            }
            ureq::Error::Status(code, _) => anyhow!("GitHub answered with error {code}."),
            ureq::Error::Transport(err) => anyhow!("Couldn't reach GitHub: {err}"),
        })?;
    let release: ApiRelease = serde_json::from_reader(response.into_reader()).context("Unexpected answer from GitHub")?;
    parse_release(release)
}

/// Whether a release page URL points at this repository's releases on GitHub.
fn is_release_page_url(url: &str) -> bool {
    let prefix = format!("https://github.com/{REPO}/releases/");
    url.starts_with(&prefix)
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
        && !url[prefix.len()..].split('/').any(|seg| seg == "..")
}

/// Whether a download URL points at this repository's release downloads on GitHub.
/// Tests serve fixtures from a local `127.0.0.1` server.
fn is_allowed_download_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    #[cfg(test)]
    if url.starts_with("http://127.0.0.1:") {
        return true;
    }
    let prefix = format!("https://github.com/{REPO}/releases/download/");
    url.starts_with(&prefix) && !url[prefix.len()..].split('/').any(|seg| seg == "..")
}

fn parse_release(release: ApiRelease) -> Result<Release> {
    if release.draft || release.prerelease {
        bail!("The latest release is not final yet.");
    }
    let version =
        parse_version(&release.tag_name).ok_or_else(|| anyhow!("The latest release has an unexpected tag, {}.", release.tag_name))?;
    let candidate = release_candidate(&release.tag_name);
    // Rebuilt from the parsed numbers, never the tag itself, as it goes into names and links.
    let (a, b, c) = version;
    let version_text = match candidate {
        Some(candidate) => format!("{a}.{b}.{c}-rc{candidate}"),
        None => format!("{a}.{b}.{c}"),
    };
    let exact = |name: String| release.assets.iter().find(|asset| asset.name == name).cloned();
    // Only the versioned names: releases before 0.9.7 also had unversioned copies, but they
    // weren't signed and are older than this program.
    let signed = |name: String| {
        exact(name).map(|mut asset| {
            asset.signature = exact(format!("{}.minisig", asset.name)).map(Box::new);
            asset
        })
    };
    Ok(Release {
        version,
        candidate,
        tag: release.tag_name.clone(),
        // Opened in the browser: only ever a release page of this repository on GitHub.
        url: if is_release_page_url(&release.html_url) {
            release.html_url.clone()
        } else {
            format!("https://github.com/{REPO}/releases/tag/v{version_text}")
        },
        notes: release.body.clone().unwrap_or_default(),
        exe: signed(format!("Komando-{version_text}-x64.exe")),
        msi: signed(format!("Komando-{version_text}-x64.msi")),
        tarball: signed(format!("Komando-{version_text}-linux-x86_64.tar.gz")),
        dmg: signed(format!("Komando-{version_text}-macos-arm64.dmg")),
    })
}

/// The public half of the key releases are signed with. Its secret half is kept off GitHub;
/// see `packaging/sign-release.sh`.
const RELEASE_KEY: &str = include_str!("../packaging/release-key.pub");

/// A `.minisig` file is a few hundred bytes.
const MAX_SIGNATURE_SIZE: u64 = 4096;

/// Download `asset` to `dest`, counting bytes into `progress`. The file is written next to
/// `dest` first and only moved there once its size, digest and signature check out. Returns its
/// SHA-256, in hex, for checking it again just before it is installed.
pub fn download(asset: &Asset, dest: &Path, progress: Arc<AtomicU64>) -> Result<String> {
    let key = minisign_verify::PublicKey::decode(RELEASE_KEY).map_err(|err| anyhow!("Komando's release key is unreadable: {err}"))?;
    download_with_key(asset, dest, progress, &key)
}

fn download_with_key(asset: &Asset, dest: &Path, progress: Arc<AtomicU64>, key: &minisign_verify::PublicKey) -> Result<String> {
    // Without a digest, nothing but the size would show the file is the one released: fail
    // closed rather than install it unchecked. Every release asset since mid-2025 has one.
    let expected = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow!("GitHub lists no SHA-256 checksum for {}, so it can't be checked and isn't downloaded.", asset.name))?
        .to_string();
    if !is_allowed_download_url(&asset.browser_download_url) {
        bail!("Refusing to download {} from an unexpected address.", asset.name);
    }
    let signature = fetch_signature(asset)?;
    let not_official = || anyhow!("{} isn't signed with Komando's release key, so it isn't installed.", asset.name);
    let mut verifier = key.verify_stream(&signature).map_err(|_| not_official())?;
    let response = get(&asset.browser_download_url, None).map_err(|err| anyhow!("Couldn't download {}: {err}", asset.name))?;
    let partial = dest.with_extension("part");
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).with_context(|| format!("Couldn't create {}", dir.display()))?;
    }
    let mut file = fs::File::create(&partial).with_context(|| format!("Couldn't write {}", partial.display()))?;
    let saving = || format!("Couldn't save the download to {}", partial.display());
    // The file is closed when this returns, so a failed download can be removed below.
    let result = (|| -> Result<String> {
        let mut reader = response.into_reader();
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = reader.read(&mut buffer).context("The download was interrupted")?;
            if read == 0 {
                break;
            }
            // A server that keeps sending past the listed size would otherwise fill the disk.
            if total + read as u64 > asset.size {
                bail!("The download is larger than the {} bytes GitHub lists for it.", asset.size);
            }
            file.write_all(&buffer[..read]).with_context(saving)?;
            hasher.update(&buffer[..read]);
            verifier.update(&buffer[..read]);
            total += read as u64;
            progress.store(total, Ordering::Relaxed);
        }
        // On the disk before it takes the program's place: a power cut soon after the update
        // could otherwise leave a program of zeros there.
        file.sync_all().with_context(saving)?;
        drop(file);
        if total != asset.size {
            bail!("The download is incomplete ({total} of {} bytes).", asset.size);
        }
        let actual = crate::text::hex(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(&expected) {
            bail!("The download doesn't match the checksum GitHub lists for it.");
        }
        verifier.finalize().map_err(|_| not_official())?;
        // Only now is the comment known to be the signer's.
        if !signs_file(signature.trusted_comment(), &asset.name) {
            bail!("The signature attached to {} was made for another file, so it isn't installed.", asset.name);
        }
        crate::model::rename_with_retries(&partial, dest).with_context(|| format!("Couldn't put the download at {}", dest.display()))?;
        Ok(actual)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

/// The `.minisig` attached for `asset`, not yet checked.
fn fetch_signature(asset: &Asset) -> Result<minisign_verify::Signature> {
    let unsigned = || anyhow!("{} has no signature attached, so it can't be checked and isn't downloaded.", asset.name);
    let file = asset.signature.as_deref().filter(|sig| sig.is_ready()).ok_or_else(unsigned)?;
    if !is_allowed_download_url(&file.browser_download_url) {
        bail!("Refusing to download the signature for {} from an unexpected address.", asset.name);
    }
    if file.size > MAX_SIGNATURE_SIZE {
        bail!("The signature attached to {} is too large to be one.", asset.name);
    }
    let response = get(&file.browser_download_url, None).map_err(|err| anyhow!("Couldn't download the signature for {}: {err}", asset.name))?;
    let mut text = String::new();
    response
        .into_reader()
        .take(MAX_SIGNATURE_SIZE)
        .read_to_string(&mut text)
        .with_context(|| format!("Couldn't download the signature for {}", asset.name))?;
    minisign_verify::Signature::decode(&text).map_err(|err| anyhow!("The signature attached to {} is unreadable: {err}", asset.name))
}

/// Whether a signature's trusted comment, `timestamp:…<TAB>file:<name><TAB>hashed` as minisign
/// writes it, names `name`.
fn signs_file(trusted_comment: &str, name: &str) -> bool {
    trusted_comment.split('\t').any(|field| field.strip_prefix("file:") == Some(name))
}

/// How this copy of Komando gets updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// Replace the program file in place, then restart.
    Portable { exe: PathBuf },
    /// Run the new installer. `all_users`: installed for all users, so Windows asks for
    /// administrator rights.
    Installer { all_users: bool },
    /// Linux and macOS: Komando can't replace itself there yet, so the user downloads the
    /// new version from the release page.
    Unsupported,
}

/// What the update prompt says where Komando can't install updates itself.
pub const MANUAL_UPDATE: &str = "Download the new version from the release page.";

/// The file the MSI puts next to `komando.exe` (see packaging/installed-with-msi.txt).
pub const MSI_MARKER: &str = "installed-with-msi.txt";

pub fn install_kind() -> InstallKind {
    if !cfg!(windows) || crate::platform::is_packaged() {
        return InstallKind::Unsupported;
    }
    let Ok(exe) = std::env::current_exe() else { return InstallKind::Installer { all_users: true } };
    let Some(dir) = exe.parent() else { return InstallKind::Installer { all_users: true } };
    // A folder we can't write to is Program Files: the MSI, for all users. One we can write
    // to is the MSI for one user if it left its marker, else a portable copy.
    let probe = dir.join(".komando-update-probe");
    let writable = match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    };
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let for_all_users = program_files.is_some_and(|program_files| is_inside(dir, &program_files));
    kind_for(exe.clone(), writable, dir.join(MSI_MARKER).is_file(), for_all_users)
}

/// `for_all_users`: it is where the MSI for all users goes. Run as administrator, Komando can
/// write there too, and the MSI for one user would add a second copy beside the old one.
fn kind_for(exe: PathBuf, writable: bool, has_msi_marker: bool, for_all_users: bool) -> InstallKind {
    match (writable, has_msi_marker) {
        (false, _) => InstallKind::Installer { all_users: true },
        (true, true) => InstallKind::Installer { all_users: for_all_users },
        (true, false) => InstallKind::Portable { exe },
    }
}

/// Whether `dir` is in `parent`, however either is written (case, short names, links).
fn is_inside(dir: &Path, parent: &Path) -> bool {
    matches!((fs::canonicalize(dir), fs::canonicalize(parent)), (Ok(dir), Ok(parent)) if dir.starts_with(&parent))
}

fn old_exe(exe: &Path) -> PathBuf {
    exe.with_extension("exe.old")
}

/// Check that `path` still matches `expected` (lowercase hex SHA-256) before installing it.
pub fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    let mut file = fs::File::open(path).with_context(|| format!("Couldn't open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).with_context(|| format!("Couldn't read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = crate::text::hex(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("The downloaded update changed before it could be installed. Please try again.");
    }
    Ok(())
}

/// Put the downloaded program in place of the running one. The running file is renamed
/// aside (Windows allows that) and removed at a later start, once nothing runs from it.
pub fn replace_exe(exe: &Path, new_exe: &Path) -> Result<()> {
    let old = old_exe(exe);
    let _ = fs::remove_file(&old);
    crate::model::rename_with_retries(exe, &old).with_context(|| format!("Couldn't move {} aside", exe.display()))?;
    if let Err(err) = crate::model::rename_with_retries(new_exe, exe) {
        // Put the old one back so Komando still starts.
        let failed = format!("Couldn't put the new version at {}", exe.display());
        if let Err(restore) = crate::model::rename_with_retries(&old, exe) {
            // Nothing is at `exe` now: say where the program is, or the user is left with none.
            log::error!("putting {} back from {}: {restore}", exe.display(), old.display());
            return Err(err).with_context(|| {
                format!("{failed}, nor put the current one back ({restore}). Rename {} to {} to start Komando again", old.display(), exe.display())
            });
        }
        return Err(err).with_context(|| failed);
    }
    Ok(())
}

/// Remove what an earlier update left behind. Call at startup. The `.old` exe can't be
/// deleted while the process that was renamed to it is still running, so that removal is
/// best effort and a later start finishes it.
pub fn clean_up() {
    if crate::platform::is_packaged() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        clean_up_portable(&exe);
    }
    remove_installers(&installer_dir());
}

fn clean_up_portable(exe: &Path) {
    let _ = fs::remove_file(old_exe(exe));
    let Some(dir) = exe.parent() else { return };
    let prefix = portable_download_prefix(exe);
    let legacy = [exe.with_extension("download"), exe.with_extension("part")];
    crate::model::remove_older_than(dir, STALE_DOWNLOAD_AGE, |path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        legacy.iter().any(|l| l == path)
            || (name.starts_with(&prefix) && matches!(path.extension().and_then(|s| s.to_str()), Some("download" | "part")))
    });
}

fn portable_download_prefix(exe: &Path) -> String {
    format!("{}.komando-update-", exe.file_name().unwrap_or_default().to_string_lossy())
}

/// Remove only week-old downloads from our own directory. A second Komando window may
/// still be downloading or using a recent installer when this window starts.
fn remove_installers(dir: &Path) {
    crate::model::remove_older_than(dir, STALE_DOWNLOAD_AGE, |path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with("Komando-") && (name.ends_with(".msi") || name.ends_with(".part") || name.ends_with(".ready"))
    });
}

/// How long an update download is kept: a week.
const STALE_DOWNLOAD_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Where downloaded installers go.
fn installer_dir() -> PathBuf {
    std::env::temp_dir().join("Komando updates")
}

/// Where a download for `kind` goes.
///
/// Each attempt gets a fresh filename so windows cannot overwrite one another's files.
/// Portable downloads stay beside the program so replacement is a same-volume rename.
pub fn download_path(kind: &InstallKind, release: &Release) -> PathBuf {
    match kind {
        InstallKind::Portable { exe } => {
            let unique = uuid::Uuid::new_v4().simple().to_string();
            exe.with_file_name(format!("{}{unique}.download", portable_download_prefix(exe)))
        }
        _ => {
            let unique = uuid::Uuid::new_v4().simple().to_string();
            installer_dir().join(format!("Komando-{}-x64-{unique}.msi", release.version_text()))
        }
    }
}

/// Hand installation to an unelevated helper which waits for us to exit, runs the MSI
/// (elevating only that process when necessary), then reopens Komando as the original user.
///
/// `sha256` is the installer's digest from [`download`]: the helper checks it again right
/// before Windows Installer starts, as the file sits in a folder other programs can write to.
pub fn run_installer(msi: &Path, sha256: &str, all_users: bool, data_dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use base64::Engine as _;
        use std::os::windows::process::CommandExt;
        use std::time::Instant;

        let exe = std::env::current_exe().context("Couldn't find Komando to restart it")?;
        let system_root = std::env::var_os("SystemRoot").context("Couldn't locate Windows")?;
        let powershell = PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let script = include_str!("update-install.ps1");
        let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
        let ready = msi.with_extension("ready");
        let _ = fs::remove_file(&ready);
        fs::create_dir_all(data_dir).context("Couldn't prepare the update status file")?;
        let mut child = std::process::Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", &encoded])
            .env("KOMANDO_UPDATE_MSI", msi)
            .env("KOMANDO_UPDATE_SHA256", sha256)
            .env("KOMANDO_UPDATE_EXE", exe)
            .env("KOMANDO_UPDATE_PARENT", std::process::id().to_string())
            .env("KOMANDO_UPDATE_ALL_USERS", if all_users { "1" } else { "0" })
            .env("KOMANDO_UPDATE_READY", &ready)
            .env("KOMANDO_UPDATE_ERROR", data_dir.join("update-error.txt"))
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .spawn()
            .context("Couldn't start the update helper")?;
        let started = Instant::now();
        loop {
            if ready.is_file() {
                return Ok(());
            }
            if let Some(status) = child.try_wait()? {
                bail!("The update helper stopped before installation could start ({status}). Komando is still open.");
            }
            if started.elapsed() >= Duration::from_secs(15) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("The update helper did not start in time. Komando is still open; please try again.");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (msi, sha256, all_users, data_dir);
        bail!(MANUAL_UPDATE)
    }
}

/// An unsuccessful installer handoff reopens the app and leaves its explanation here.
pub fn take_install_error(data_dir: &Path) -> Option<String> {
    let path = data_dir.join("update-error.txt");
    let message = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(path);
    Some(message)
}

/// Start the (new) program again. The caller quits.
pub fn relaunch(exe: &Path) -> Result<()> {
    // Told to wait for this one to quit: otherwise it finds this window still open, hands
    // over to it and exits, and no Komando is left once this one quits.
    #[cfg(windows)]
    crate::platform::instance::relaunch_exe(exe).context("Couldn't start the new version")?;
    #[cfg(not(windows))]
    std::process::Command::new(exe).spawn().context("Couldn't start the new version")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_server_plain_and_per_protocol() {
        assert_eq!(proxy_for_scheme("proxy.corp:8080", true).as_deref(), Some("http://proxy.corp:8080"));
        assert_eq!(proxy_for_scheme(" http://p:3128 ", false).as_deref(), Some("http://p:3128"));
        let multi = "http=a:80;https=b:443;ftp=c:21;socks=d:1080";
        assert_eq!(proxy_for_scheme(multi, true).as_deref(), Some("http://b:443"));
        assert_eq!(proxy_for_scheme(multi, false).as_deref(), Some("http://a:80"));
        assert_eq!(proxy_for_scheme("http=a:80", true).as_deref(), Some("http://a:80"));
        assert_eq!(proxy_for_scheme("socks=d:1080", true), None);
        assert_eq!(proxy_for_scheme("HTTPS=b:443", true).as_deref(), Some("http://b:443"));
        assert_eq!(proxy_for_scheme("", true), None);
    }

    #[test]
    fn proxy_override_patterns() {
        let over = "localhost;127.*;*.corp.example;<local>";
        assert!(bypassed("localhost", over));
        assert!(bypassed("127.0.0.1", over));
        assert!(bypassed("git.corp.example", over));
        assert!(bypassed("intranet", over));
        assert!(!bypassed("api.github.com", over));
        assert!(!bypassed("api.github.com", ""));
        // Many wildcards must finish quickly without exponential backtracking.
        assert!(!bypassed("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!", "*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*b"));
    }

    /// Real request, run by hand: `cargo test --lib update::tests::live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_github_request() {
        let release = fetch_latest().expect("latest release");
        println!("latest: {}", release.tag);
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("komando-update-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A key made for these tests only, and signatures of `INSTALLER` made with it (minisign
    /// 0.12, `minisign -S -s test.key -m Komando-9.0.1-x64.msi Komando-9.0.1-x64.exe`).
    const TEST_KEY: &str = "untrusted comment: minisign public key 5B42557B5DD86DDD\nRWTdbdhde1VCWzbxj0SIbehn+auqyR1wIY9DSrjcCs/8lGaUFgeDJnV5\n";
    const INSTALLER: &[u8] = b"new installer";
    const MSI_SIGNATURE: &str = "untrusted comment: signature from minisign secret key
RUTdbdhde1VCWxnNLWUevBWMcI2tvSuQlND3NxtqTiA107c+NBOqDhvq/fBW/C5jacImnqJIMFvY6Jl4Vie29nYWvRmccCaTXg0=
trusted comment: timestamp:1796038968\tfile:Komando-9.0.1-x64.msi\thashed
XO7Sf9ZPsQJddyqek+N0RiJ38ndlzaJYW/BxEmegRn6XlnIh0I7pqHnsa4yKTtN6z7meiOul5ZPyWJDp05jICQ==
";
    /// The same bytes, signed under the EXE's name.
    const EXE_SIGNATURE: &str = "untrusted comment: signature from minisign secret key
RUTdbdhde1VCWxnNLWUevBWMcI2tvSuQlND3NxtqTiA107c+NBOqDhvq/fBW/C5jacImnqJIMFvY6Jl4Vie29nYWvRmccCaTXg0=
trusted comment: timestamp:1796038968\tfile:Komando-9.0.1-x64.exe\thashed
Pt/gIXCnzKs3mMFOLwP1V6j8e0QbEEH+knMWhpnfnkXiRooiTsXwg85SgrrMVhhb1TdSOcLVqtgzXRrQ4Q7DAA==
";
    /// The MSI signed with another key.
    const OTHER_KEY_SIGNATURE: &str = "untrusted comment: signature from minisign secret key
RURpeISNjbLFRuMCG33QfyCHpOtgh2tBaTYU/afZSBX9RDr9pufAlifjPcjGKHRUMQwCTwEGEac1okpclOzdcvq9rcmj0w6o/QU=
trusted comment: timestamp:1796038968\tfile:Komando-9.0.1-x64.msi\thashed
jm4TwAL6fDKCQRWWkX+ngw0TV+Il/nP5eeH0ghbH6Hh3PaTIaMPjBJ8zIKEaRZFkdRbnBzWwR/SJ8A11W8CLBQ==
";
    const MSI: &str = "Komando-9.0.1-x64.msi";

    fn test_key() -> minisign_verify::PublicKey {
        minisign_verify::PublicKey::decode(TEST_KEY).unwrap()
    }

    /// Serve `body` as `MSI` and `signature` as its `.minisig` (`None`: not attached), without
    /// depending on a release or an internet connection. `listed` is the content the asset's
    /// size and digest describe.
    fn download_fixture(body: &'static [u8], listed: &'static [u8], signature: Option<&'static str>) -> (Asset, Server) {
        use std::io::BufRead;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = done.clone();
        let handle = std::thread::spawn(move || {
            // One connection for each file asked for. A refused download may stop before
            // asking for the file, so serve until the test is done.
            listener.set_nonblocking(true).unwrap();
            let started = std::time::Instant::now();
            while !stop.load(Ordering::Relaxed) && started.elapsed() < Duration::from_secs(10) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(err) => panic!("{err}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = std::io::BufReader::new(&stream);
                let mut first = String::new();
                request.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    assert_ne!(request.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                let content: &[u8] = if first.contains(".minisig ") { signature.unwrap().as_bytes() } else { body };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", content.len()).unwrap();
                stream.write_all(content).unwrap();
                if !first.contains(".minisig ") {
                    return;
                }
            }
        });
        let digest = format!("sha256:{}", crate::text::hex(&Sha256::digest(listed)));
        let signature = signature.map(|sig| {
            Box::new(Asset {
                name: format!("{MSI}.minisig"),
                browser_download_url: format!("{base}/{MSI}.minisig"),
                size: sig.len() as u64,
                digest: None,
                signature: None,
            })
        });
        let asset = Asset { name: MSI.into(), browser_download_url: format!("{base}/{MSI}"), size: listed.len() as u64, digest: Some(digest), signature };
        (asset, Server { done, handle })
    }

    struct Server {
        done: Arc<std::sync::atomic::AtomicBool>,
        handle: std::thread::JoinHandle<()>,
    }

    impl Server {
        fn finish(self) {
            self.done.store(true, Ordering::Relaxed);
            self.handle.join().unwrap();
        }
    }

    #[test]
    fn retrying_a_download_leaves_an_open_installer_alone() {
        let release = parse_release(api("v9.0.1", &[MSI, "Komando-9.0.1-x64.msi.minisig"])).unwrap();
        // Keep the fixture out of the real updater's directory.
        let dir = TestDir::new();
        let kind = InstallKind::Installer { all_users: true };
        let first = dir.0.join(download_path(&kind, &release).file_name().unwrap());
        fs::write(&first, b"previous installer").unwrap();
        let mut options = fs::OpenOptions::new();
        options.read(true);
        // Windows Installer can keep an MSI open without allowing replacement or deletion.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ
        }
        let open_installer = options.open(&first).unwrap();

        let next = dir.0.join(download_path(&kind, &release).file_name().unwrap());
        let (asset, server) = download_fixture(INSTALLER, INSTALLER, Some(MSI_SIGNATURE));
        let progress = Arc::new(AtomicU64::new(0));
        let result = download_with_key(&asset, &next, progress.clone(), &test_key());
        server.finish();
        assert_eq!(result.unwrap(), crate::text::hex(&Sha256::digest(INSTALLER)));
        assert_eq!(fs::read(&first).unwrap(), b"previous installer");
        assert_eq!(fs::read(&next).unwrap(), INSTALLER);
        assert_eq!(progress.load(Ordering::Relaxed), asset.size);
        drop(open_installer);
    }

    /// A download that fails its checks leaves nothing behind to install.
    fn refused(body: &'static [u8], listed: &'static [u8], signature: Option<&'static str>) -> String {
        let dir = TestDir::new();
        let dest = dir.0.join("Komando-9.0.1-x64.msi");
        let (asset, server) = download_fixture(body, listed, signature);
        let result = download_with_key(&asset, &dest, Arc::new(AtomicU64::new(0)), &test_key());
        server.finish();
        assert!(!dest.exists());
        assert!(!dest.with_extension("part").exists());
        format!("{:#}", result.unwrap_err())
    }

    #[test]
    fn a_download_needs_the_release_signature_for_that_file() {
        // Replaced together with the digest GitHub lists, as whoever controls the account could.
        assert!(refused(b"bad installer", b"bad installer", Some(MSI_SIGNATURE)).contains("isn't signed with Komando's release key"));
        // Signed, but not with the release key.
        assert!(refused(INSTALLER, INSTALLER, Some(OTHER_KEY_SIGNATURE)).contains("isn't signed with Komando's release key"));
        // Signed with it, but for another file: the EXE can't stand in for the MSI.
        assert!(refused(INSTALLER, INSTALLER, Some(EXE_SIGNATURE)).contains("made for another file"));
        assert!(refused(INSTALLER, INSTALLER, Some("not a signature")).contains("unreadable"));
        assert!(refused(INSTALLER, INSTALLER, None).contains("no signature attached"));
        // The digest is still checked first.
        assert!(refused(b"bad installer", INSTALLER, Some(MSI_SIGNATURE)).contains("checksum"));
    }

    #[test]
    fn the_release_key_is_readable() {
        minisign_verify::PublicKey::decode(RELEASE_KEY).unwrap();
        assert!(signs_file("timestamp:1796038968\tfile:Komando-9.0.1-x64.msi\thashed", MSI));
        assert!(!signs_file("timestamp:1796038968\tfile:Komando-9.0.1-x64.msi.old\thashed", MSI));
        assert!(!signs_file("file:Komando-9.0.1-x64.msi extra", MSI));
        assert!(!signs_file("", MSI));
    }

    #[test]
    fn install_kind_tells_msi_installs_from_portable_copies() {
        let exe = PathBuf::from(r"C:\Komando\komando.exe");
        assert_eq!(kind_for(exe.clone(), false, false, false), InstallKind::Installer { all_users: true });
        assert_eq!(kind_for(exe.clone(), false, true, true), InstallKind::Installer { all_users: true });
        assert_eq!(kind_for(exe.clone(), true, true, false), InstallKind::Installer { all_users: false });
        assert_eq!(kind_for(exe.clone(), true, false, false), InstallKind::Portable { exe });
    }

    /// Run as administrator, Komando can write to Program Files: its installation for all users
    /// must still be updated for all users, not joined by one for this user alone.
    #[test]
    fn an_administrator_updates_an_installation_for_all_users_in_place() {
        let exe = PathBuf::from(r"C:\Program Files\Komando\komando.exe");
        assert_eq!(kind_for(exe, true, true, true), InstallKind::Installer { all_users: true });

        let dir = TestDir::new();
        let program_files = dir.0.join("Program Files");
        let installed = program_files.join("Komando");
        fs::create_dir_all(&installed).unwrap();
        fs::create_dir_all(dir.0.join("Program Files (x86)")).unwrap();
        assert!(is_inside(&installed, &program_files));
        assert!(!is_inside(&dir.0.join("Program Files (x86)"), &program_files), "a longer name isn't inside");
        assert!(!is_inside(&dir.0, &program_files));
        #[cfg(windows)]
        assert!(is_inside(&dir.0.join("PROGRAM FILES").join("komando"), &program_files), "Windows ignores case");
    }

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(parse_version("v0.1.12"), Some((0, 1, 12)));
        assert_eq!(parse_version("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("v1.0.0-beta.2"), Some((1, 0, 0)));
        assert_eq!(parse_version("v1.0"), None);
        assert_eq!(parse_version("latest"), None);
        assert!((0, 1, 10) > (0, 1, 9));
        assert!((0, 2, 0) > (0, 1, 99));
    }

    #[test]
    fn release_candidate_can_update_to_the_final_release() {
        assert!(release_is_newer((1, 0, 0), "v1.0.0", "1.0.0-rc1"));
        assert!(!release_is_newer((0, 11, 1), "v0.11.1", "1.0.0-rc1"));
        assert!(!release_is_newer((1, 0, 0), "v1.0.0", "1.0.0+build-1"));
        assert!(!release_is_newer((1, 0, 0), "v1.0.0-rc1", "1.0.0-rc1"), "the same candidate isn't an update");
        assert!(release_is_newer((1, 0, 0), "v1.0.0-rc2", "1.0.0-rc1"));
        assert!(release_is_newer((1, 0, 0), "v1.0.0-rc10", "1.0.0-rc9"), "candidates compare as numbers");
        assert!(!release_is_newer((1, 0, 0), "v1.0.0-rc1", "1.0.0"), "a final release isn't replaced by its candidate");
        assert!(release_is_newer((1, 0, 0), "v1.0.0-rc1", "0.11.1"));
        assert!(!release_is_newer((1, 0, 0), "v1.0.0-beta", "1.0.0-rc1"));

        let promoted = parse_release(api("v1.0.0-rc1", &["Komando-1.0.0-rc1-x64.msi", "Komando-1.0.0-x64.msi"])).unwrap();
        assert_eq!(promoted.version_text(), "1.0.0-rc1");
        assert_eq!(promoted.msi.unwrap().name, "Komando-1.0.0-rc1-x64.msi", "the candidate's own file, not the copy for 0.11");
        let mut candidate = api("v1.0.0-rc1", &[]);
        candidate.prerelease = true;
        assert!(parse_release(candidate).is_err());
    }

    #[test]
    fn release_notes_preview_joins_wrapped_bullets_and_removes_inline_markdown() {
        let mut api = api("v9.0.1", &[]);
        api.body = Some("Changes since 9.0.0.\n\n### Added\n\n- A **sidebar update button**\n  with `progress`.\n- Read the [release notes](https://example.invalid).\n- Third change.\n- Fourth change.\n".into());
        let release = parse_release(api).unwrap();
        assert_eq!(release.highlights(), ["A sidebar update button with progress.", "Read the release notes.", "Third change."]);
    }

    #[test]
    fn release_notes_preview_handles_null_prose_and_long_unicode() {
        let mut release = parse_release(api("v9.0.1", &[])).unwrap();
        assert!(release.highlights().is_empty());
        release.notes = "## Release\n\nA useful update.".into();
        assert_eq!(release.highlights(), ["A useful update."]);
        release.notes = format!("- {}", "界".repeat(300));
        let preview = release.highlights();
        assert_eq!(preview[0].chars().count(), 181);
        assert!(preview[0].ends_with('…'));
        let api: ApiRelease = serde_json::from_str(r#"{"tag_name":"v9.0.1","html_url":"https://example.invalid","body":null}"#).unwrap();
        assert!(parse_release(api).unwrap().highlights().is_empty());
    }

    #[test]
    fn the_release_page_opened_is_always_on_github() {
        for url in [
            "https://example.invalid",
            "file:///C:/Windows/System32/calc.exe",
            "http://github.com/x",
            "https://github.com/other/repo/releases/tag/v9.0.1",
            "https://github.com/R4cc/komando/releases/../../other/repo",
        ] {
            let api: ApiRelease = serde_json::from_str(&format!(r#"{{"tag_name":"v9.0.1","html_url":"{url}","body":null}}"#)).unwrap();
            assert_eq!(parse_release(api).unwrap().url, format!("https://github.com/{REPO}/releases/tag/v9.0.1"));
        }
        // A tag with extra path characters falls back to the parsed numeric version.
        let injected: ApiRelease = serde_json::from_str(r#"{"tag_name":"v9.0.1/../../../evil","html_url":"https://example.invalid","body":null}"#).unwrap();
        assert_eq!(parse_release(injected).unwrap().url, format!("https://github.com/{REPO}/releases/tag/v9.0.1"));

        let page = format!("https://github.com/{REPO}/releases/tag/v9.0.1");
        let api: ApiRelease = serde_json::from_str(&format!(r#"{{"tag_name":"v9.0.1","html_url":"{page}","body":null}}"#)).unwrap();
        assert_eq!(parse_release(api).unwrap().url, page);

        // Download URLs must point to this repository's GitHub release downloads.
        assert!(is_allowed_download_url(&format!("https://github.com/{REPO}/releases/download/v9.0.1/Komando-9.0.1-x64.msi")));
        assert!(!is_allowed_download_url("https://example.invalid/Komando-9.0.1-x64.msi"));
        assert!(!is_allowed_download_url("https://github.com/other/repo/releases/download/v9.0.1/x.msi"));
        assert!(!is_allowed_download_url(&format!("https://github.com/{REPO}/releases/download/v9.0.1/../../evil")));
    }

    #[test]
    fn installer_failures_are_reported_once_on_restart() {
        let dir = TestDir::new();
        assert!(take_install_error(&dir.0).is_none());
        fs::write(dir.0.join("update-error.txt"), "The update was canceled.").unwrap();
        assert_eq!(take_install_error(&dir.0).as_deref(), Some("The update was canceled."));
        assert!(take_install_error(&dir.0).is_none());
    }

    fn api(tag: &str, assets: &[&str]) -> ApiRelease {
        ApiRelease {
            tag_name: tag.into(),
            html_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
            body: None,
            draft: false,
            prerelease: false,
            assets: assets
                .iter()
                .map(|name| Asset {
                    name: name.to_string(),
                    browser_download_url: format!("https://example.invalid/{name}"),
                    size: 1,
                    digest: None,
                    signature: None,
                })
                .collect(),
        }
    }

    #[test]
    fn releases_pick_their_files() {
        let release = parse_release(api(
            "v9.0.1",
            &["Komando-x64.msi", "Komando-9.0.1-x64.exe", "Komando-9.0.1-x64.msi", "Komando-x64.exe", "Komando-9.0.1-x64.msi.minisig"],
        ))
        .unwrap();
        assert_eq!(release.version, (9, 0, 1));
        assert!(release.is_newer());
        let exe = release.exe.unwrap();
        assert_eq!(exe.name, "Komando-9.0.1-x64.exe");
        assert!(exe.signature.is_none());
        let msi = release.msi.unwrap();
        assert_eq!(msi.name, "Komando-9.0.1-x64.msi");
        assert_eq!(msi.signature.unwrap().name, "Komando-9.0.1-x64.msi.minisig");
        // The unversioned copies older releases had are never picked.
        let release = parse_release(api("v9.0.2", &["Komando-x64.msi", "Komando-x64.msi.minisig"])).unwrap();
        assert!(release.exe.is_none() && release.msi.is_none());
        assert!(!parse_release(api("v0.0.1", &[])).unwrap().is_newer());
        assert!(parse_release(api("nightly", &[])).is_err());

        let release = parse_release(api(
            "v9.0.1",
            &["Komando-9.0.1-linux-x86_64.tar.gz", "Komando-9.0.1-macos-arm64.dmg"],
        ))
        .unwrap();
        assert_eq!(release.tarball.unwrap().name, "Komando-9.0.1-linux-x86_64.tar.gz");
        assert_eq!(release.dmg.unwrap().name, "Komando-9.0.1-macos-arm64.dmg");
        assert!(release.exe.is_none() && release.msi.is_none());
    }

    const SIGNED_WINDOWS: [&str; 4] = ["Komando-9.0.1-x64.exe", "Komando-9.0.1-x64.exe.minisig", "Komando-9.0.1-x64.msi", "Komando-9.0.1-x64.msi.minisig"];

    #[test]
    fn updates_wait_for_the_download_for_each_install_type() {
        let portable = InstallKind::Portable { exe: PathBuf::from("komando.exe") };
        let per_user = InstallKind::Installer { all_users: false };
        let all_users = InstallKind::Installer { all_users: true };
        let windows = [&portable, &per_user, &all_users];
        let kinds = [&portable, &per_user, &all_users, &InstallKind::Unsupported];

        // Publishing the release starts the build; it is not an available update yet.
        let release = parse_release(api("v9.0.1", &[])).unwrap();
        assert!(release.is_newer());
        for kind in kinds {
            assert!(!release.is_available_for(kind), "{kind:?}");
            assert!(release.asset_for(kind).is_none());
        }

        // Built but not signed yet: the release key's holder signs after the build.
        let release = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.exe", "Komando-9.0.1-x64.msi"])).unwrap();
        for kind in kinds {
            assert!(!release.is_available_for(kind), "{kind:?}");
            assert!(release.asset_for(kind).is_none());
        }
        // A signature doesn't make an update without its file.
        let release = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.exe.minisig"])).unwrap();
        assert!(!release.is_available_for(&portable));

        // The files can appear separately. An EXE cannot update an MSI installation.
        let release = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.exe", "Komando-9.0.1-x64.exe.minisig", "Komando-9.0.1-x64.msi"])).unwrap();
        assert!(release.is_available_for(&portable));
        assert!(!release.is_available_for(&per_user));
        assert!(!release.is_available_for(&all_users));
        // A Windows file never makes a Linux or macOS update available.
        assert!(!release.is_available_for(&InstallKind::Unsupported));
        assert_eq!(release.asset_for(&portable).unwrap().name, "Komando-9.0.1-x64.exe");

        let release = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.msi", "Komando-9.0.1-x64.msi.minisig"])).unwrap();
        assert!(!release.is_available_for(&portable));
        assert!(release.is_available_for(&per_user));
        assert!(release.is_available_for(&all_users));
        assert_eq!(release.asset_for(&per_user).unwrap().name, "Komando-9.0.1-x64.msi");

        let release = parse_release(api("v9.0.1", &SIGNED_WINDOWS)).unwrap();
        for kind in windows {
            assert!(release.is_available_for(kind), "{kind:?}");
        }

        let old = parse_release(api("v0.0.1", &["Komando-0.0.1-x64.exe", "Komando-0.0.1-x64.exe.minisig", "Komando-0.0.1-x64.msi", "Komando-0.0.1-x64.msi.minisig"])).unwrap();
        for kind in kinds {
            assert!(!old.is_available_for(kind), "{kind:?}");
        }
    }

    #[test]
    fn linux_and_macos_updates_wait_for_their_own_download() {
        let tarball = "Komando-9.0.1-linux-x86_64.tar.gz";
        let tarball_sig = "Komando-9.0.1-linux-x86_64.tar.gz.minisig";
        let dmg = "Komando-9.0.1-macos-arm64.dmg";
        let dmg_sig = "Komando-9.0.1-macos-arm64.dmg.minisig";
        // The Windows files don't count for Linux or macOS, whichever OS runs the tests.
        let windows = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.exe", "Komando-9.0.1-x64.msi"])).unwrap();
        assert!(windows.manual_download("linux", "x86_64").is_none());
        assert!(windows.manual_download("macos", "aarch64").is_none());

        // Unsigned Linux/macOS files are not offered yet.
        let unsigned = parse_release(api("v9.0.1", &[tarball, dmg])).unwrap();
        assert!(unsigned.manual_download("linux", "x86_64").is_none());
        assert!(unsigned.manual_download("macos", "aarch64").is_none());

        // Each platform is offered only with its own signed file.
        let linux_only = parse_release(api("v9.0.1", &[tarball, tarball_sig])).unwrap();
        assert_eq!(linux_only.manual_download("linux", "x86_64").unwrap().name, tarball);
        assert!(linux_only.manual_download("macos", "aarch64").is_none());
        let macos_only = parse_release(api("v9.0.1", &[dmg, dmg_sig])).unwrap();
        assert_eq!(macos_only.manual_download("macos", "aarch64").unwrap().name, dmg);
        assert!(macos_only.manual_download("linux", "x86_64").is_none());

        // Only the file for the running OS counts: the host decides what Unsupported means.
        let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
        for release in [&linux_only, &macos_only] {
            let expected = release.manual_download(os, arch).is_some();
            assert_eq!(release.is_available_for(&InstallKind::Unsupported), expected, "{}", release.tag);
            assert_eq!(release.asset_for(&InstallKind::Unsupported).is_some(), expected);
        }

        // A copy built for another processor has no download to update to.
        assert!(linux_only.manual_download("linux", "aarch64").is_none());
        assert!(macos_only.manual_download("macos", "x86_64").is_none());

        // An older release's files, or other names, don't match this version's tarball or dmg.
        let other = parse_release(api(
            "v9.0.1",
            &[
                "Komando-9.0.0-linux-x86_64.tar.gz", "Komando-9.0.0-linux-x86_64.tar.gz.minisig",
                "Komando-linux-x86_64.tar.gz", "Komando-linux-x86_64.tar.gz.minisig",
                "Komando-9.0.1-linux-aarch64.tar.gz", "Komando-9.0.1-linux-aarch64.tar.gz.minisig",
                "Komando-9.0.1-macos-x86_64.dmg", "Komando-9.0.1-macos-x86_64.dmg.minisig",
            ],
        ))
        .unwrap();
        assert!(other.manual_download("linux", "x86_64").is_none());
        assert!(other.manual_download("macos", "aarch64").is_none());

        // A file still uploading (empty) doesn't offer the update yet.
        let mut building = parse_release(api("v9.0.1", &[tarball, tarball_sig])).unwrap();
        building.tarball.as_mut().unwrap().size = 0;
        assert!(building.manual_download("linux", "x86_64").is_none());
        assert!(!building.is_available_for(&InstallKind::Unsupported));
        assert!(building.asset_for(&InstallKind::Unsupported).is_none());
    }

    #[test]
    fn empty_or_unrelated_assets_do_not_make_an_update_available() {
        let portable = InstallKind::Portable { exe: PathBuf::from("komando.exe") };
        let installer = InstallKind::Installer { all_users: true };
        let unrelated = parse_release(api("v9.0.1", &["source.zip", "Komando-9.0.0-x64.exe", "Komando-9.0.0-x64.msi"])).unwrap();
        for kind in [&portable, &installer, &InstallKind::Unsupported] {
            assert!(!unrelated.is_available_for(kind));
        }

        let mut release = parse_release(api("v9.0.1", &SIGNED_WINDOWS)).unwrap();
        release.exe.as_mut().unwrap().size = 0;
        release.msi.as_mut().unwrap().browser_download_url.clear();
        for kind in [&portable, &installer, &InstallKind::Unsupported] {
            assert!(!release.is_available_for(kind));
            assert!(release.asset_for(kind).is_none());
        }

        // A signature still uploading doesn't count either.
        let mut release = parse_release(api("v9.0.1", &SIGNED_WINDOWS)).unwrap();
        release.exe.as_mut().unwrap().signature.as_mut().unwrap().size = 0;
        assert!(!release.is_available_for(&portable));
        assert!(release.is_available_for(&installer));
    }

    #[test]
    fn starting_another_portable_copy_keeps_recent_update_files() {
        let dir = TestDir::new();
        let exe = dir.0.join("komando.exe");
        let release = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.exe"])).unwrap();
        let active = download_path(&InstallKind::Portable { exe: exe.clone() }, &release);
        fs::write(&active, b"verified download").unwrap();
        fs::write(active.with_extension("part"), b"in progress").unwrap();
        clean_up_portable(&exe);
        assert_eq!(fs::read(&active).unwrap(), b"verified download");
        assert_eq!(fs::read(active.with_extension("part")).unwrap(), b"in progress");
    }

    #[test]
    fn portable_cleanup_removes_only_its_own_stale_downloads() {
        let dir = TestDir::new();
        let exe = dir.0.join("komando.exe");
        let old = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        for name in ["komando.download", "komando.part", "komando.exe.komando-update-abc.download", "komando.exe.komando-update-abc.part", "unrelated.part", "another.exe.komando-update-abc.download"] {
            fs::File::create(dir.0.join(name)).unwrap().set_modified(old).unwrap();
        }
        fs::write(dir.0.join("komando.part"), b"legacy active download").unwrap();
        clean_up_portable(&exe);
        let mut left: Vec<_> = fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["another.exe.komando-update-abc.download", "komando.part", "unrelated.part"]);
    }

    #[test]
    fn portable_downloads_do_not_share_files_between_windows() {
        let release = parse_release(api("v9.0.1", &["Komando-9.0.1-x64.exe"])).unwrap();
        let dir = TestDir::new();
        let kind = InstallKind::Portable { exe: dir.0.join("komando.exe") };
        let (a, b) = (download_path(&kind, &release), download_path(&kind, &release));
        assert_ne!(a, b, "two windows must not overwrite each other's update");
        assert_ne!(a.with_extension("part"), b.with_extension("part"));
        assert_eq!(a.parent(), Some(dir.0.as_path()), "stay on the executable's volume for rename");
    }

    #[test]
    fn cleanup_removes_only_stale_installers_and_keeps_active_downloads() {
        let dir = TestDir::new();
        let old = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        for name in [
            "Komando-0.3.0-x64.msi", "Komando-0.3.1-x64-1a2b3c4d.msi", "Komando-0.3.1-x64-1a2b3c4d.part",
            "Komando-0.3.1-x64-1a2b3c4d.ready", "other.msi", "Komando.txt",
        ] {
            fs::File::create(dir.0.join(name)).unwrap().set_modified(old).unwrap();
        }
        // A recently downloaded MSI may be waiting on its setup window, and another
        // running Komando can be writing a .part file when cleanup runs.
        fs::write(dir.0.join("Komando-recent.msi"), "x").unwrap();
        fs::write(dir.0.join("Komando-active.part"), "x").unwrap();
        fs::write(dir.0.join("Komando-active.ready"), "ready").unwrap();
        remove_installers(&dir.0);
        let mut left: Vec<String> = fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        left.sort();
        assert_eq!(left, ["Komando-active.part", "Komando-active.ready", "Komando-recent.msi", "Komando.txt", "other.msi"]);
    }

    #[test]
    fn a_download_lands_in_a_folder_that_does_not_exist_yet() {
        let dir = TestDir::new();
        let dest = dir.0.join("new folder").join("installer.msi");
        let (asset, server) = download_fixture(INSTALLER, INSTALLER, Some(MSI_SIGNATURE));
        let result = download_with_key(&asset, &dest, Arc::new(AtomicU64::new(0)), &test_key());
        server.finish();
        result.unwrap();
        assert_eq!(fs::read(&dest).unwrap(), INSTALLER);
        assert!(!dest.with_extension("part").exists());
    }

    #[test]
    fn a_download_stops_once_it_passes_the_listed_size() {
        let dir = TestDir::new();
        let dest = dir.0.join("installer.msi");
        let (mut asset, server) = download_fixture(INSTALLER, INSTALLER, Some(MSI_SIGNATURE));
        asset.size = 4;
        let result = download_with_key(&asset, &dest, Arc::new(AtomicU64::new(0)), &test_key());
        server.finish();
        let error = result.unwrap_err().to_string();
        assert!(error.contains("larger than the 4 bytes"), "{error}");
        assert!(!dest.exists());
        assert!(!dest.with_extension("part").exists());
    }

    /// Security regression: an asset without a usable SHA-256 digest is refused before anything
    /// is fetched, so an update can't be installed unchecked.
    #[test]
    fn downloads_without_a_checksum_are_refused() {
        let dir = TestDir::new();
        let dest = dir.0.join("installer.msi");
        for digest in [None, Some("md5:abc".to_string()), Some("sha256:not-hex".to_string()), Some("sha256:".to_string())] {
            let asset = Asset {
                name: "installer.msi".into(),
                browser_download_url: "https://example.invalid/installer.msi".into(),
                size: 1,
                digest: digest.clone(),
                signature: None,
            };
            let error = download(&asset, &dest, Arc::new(AtomicU64::new(0))).unwrap_err().to_string();
            assert!(error.contains("no SHA-256 checksum"), "{digest:?}: {error}");
            assert!(!dest.exists());
            assert!(!dest.with_extension("part").exists());
        }
    }

    #[test]
    fn incomplete_or_tampered_downloads_never_become_installers() {
        let dir = TestDir::new();
        for wrong_size in [true, false] {
            let dest = dir.0.join("installer.msi");
            let (mut asset, server) = download_fixture(INSTALLER, INSTALLER, Some(MSI_SIGNATURE));
            if wrong_size {
                asset.size += 1;
            } else {
                asset.digest = Some(format!("sha256:{}", "0".repeat(64)));
            }
            let result = download_with_key(&asset, &dest, Arc::new(AtomicU64::new(0)), &test_key());
            server.finish();
            let error = result.unwrap_err().to_string();
            assert!(error.contains(if wrong_size { "incomplete" } else { "checksum" }), "{error}");
            assert!(!dest.exists());
            assert!(!dest.with_extension("part").exists());
        }
    }

    #[test]
    fn download_errors_identify_the_failed_file_operation() {
        let dir = TestDir::new();
        let dest = dir.0.join("installer.msi");
        // A directory cannot be replaced by the downloaded file.
        fs::create_dir(&dest).unwrap();
        let (asset, server) = download_fixture(INSTALLER, INSTALLER, Some(MSI_SIGNATURE));
        let result = download_with_key(&asset, &dest, Arc::new(AtomicU64::new(0)), &test_key());
        server.finish();
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains(&format!("Couldn't put the download at {}:", dest.display())), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn a_temporary_windows_file_lock_does_not_fail_the_download_rename() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = TestDir::new();
        let from = dir.0.join("installer.part");
        let dest = dir.0.join("installer.msi");
        fs::write(&from, b"installer").unwrap();
        let scanner = fs::OpenOptions::new().read(true).share_mode(1).open(&from).unwrap();
        // Establish that the held handle actually prevents the rename.
        assert!(fs::rename(&from, &dest).is_err());
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(scanner);
        });
        let result = crate::model::rename_with_retries(&from, &dest);
        release.join().unwrap();
        result.unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"installer");
    }

    #[test]
    fn replacing_the_program_keeps_the_old_one_aside() {
        let dir = TestDir::new();
        let exe = dir.0.join("komando.exe");
        let new = dir.0.join("komando.download");
        fs::write(&exe, "old").unwrap();
        fs::write(&new, "new").unwrap();
        replace_exe(&exe, &new).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(fs::read_to_string(old_exe(&exe)).unwrap(), "old");
        assert!(!new.exists());
    }

    /// Downloads the latest release's program from GitHub and checks it (size, SHA-256 and
    /// signature). Releases from 0.9.7 on are signed.
    #[test]
    #[ignore]
    fn the_latest_release_downloads_and_checks_out() {
        let release = fetch_latest().unwrap();
        let asset = release.exe.or(release.msi).unwrap();
        assert!(asset.digest.is_some(), "GitHub lists no digest for {}", asset.name);
        let dest = std::env::temp_dir().join(format!("komando-update-download-{}", std::process::id()));
        let progress = Arc::new(AtomicU64::new(0));
        download(&asset, &dest, progress.clone()).unwrap();
        assert_eq!(fs::metadata(&dest).unwrap().len(), asset.size);
        assert_eq!(progress.load(Ordering::Relaxed), asset.size);
        // A wrong digest is refused and leaves nothing behind.
        let mut tampered = asset.clone();
        tampered.digest = Some(format!("sha256:{}", "0".repeat(64)));
        let other = dest.with_extension("tampered");
        assert!(download(&tampered, &other, Arc::new(AtomicU64::new(0))).is_err());
        assert!(!other.exists() && !other.with_extension("part").exists());
        fs::remove_file(&dest).unwrap();
    }

    /// Talks to GitHub. `cargo test --lib update -- --ignored`.
    #[test]
    #[ignore]
    fn the_latest_release_can_be_fetched() {
        let release = fetch_latest().unwrap();
        println!("latest: {} {:?} {:?}", release.tag, release.exe.map(|a| a.name), release.msi.map(|a| a.name));
    }
}
