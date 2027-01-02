//! Downloads and uploads across all Hosts, and the panel that lists them (opened from the
//! sidebar's Transfers entry).

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use futures::{SinkExt as _, StreamExt as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, Context, EventEmitter, FocusHandle, FontWeight, IntoElement, ListAlignment, ListOffset, ListState, MouseButton,
    MouseDownEvent, SharedString, WeakEntity, Window, div, list, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use crate::sftp::{self, DownloadRequest, DownloadRetry, Entry, ErrorKind, OpError, Progress, Remote, format_size};
pub use crate::sftp::ServerOp;
use crate::theme::{AppPalette, Appearance};
use crate::ui::file_browser::{BrowserEvent, FileBrowser};
use crate::ui::popup::{self, Popup};
use crate::ui::rows_in_view::changed_rows;
use crate::ui::widgets::{IconButtonSize, focus_outline, icon_button_sized, icon_el, progress_bar};

#[derive(Clone, Debug)]
pub enum Job {
    Download { remote_path: String, dir: PathBuf, open_after: bool },
    Upload { local: PathBuf, remote_dir: String, name: String, replace: bool },
    /// Copy, move or delete on the server: each path and, for a copy or move, where it goes. With
    /// `replace`, what is there already is replaced. Its progress counts items, not bytes; a
    /// retry takes the items that weren't finished.
    OnServer { op: ServerOp, items: Vec<(String, Option<String>)>, replace: bool },
    /// A file or folder `path` on another server (the Transfer's `copied_from`) copied into
    /// `remote_dir` as `name`, through this computer. With `replace`, what is there already is
    /// replaced.
    CopyFrom { path: String, remote_dir: String, name: String, replace: bool },
}

/// The browser a copy between servers came from, and where its connection signed in: a retry
/// copies from a connection to the same place only.
#[derive(Clone)]
pub struct CopiedFrom {
    pub browser: WeakEntity<FileBrowser>,
    pub host: SharedString,
    pub endpoint: sftp::Endpoint,
}

impl ServerOp {
    fn icon(self) -> &'static str {
        match self {
            ServerOp::Copy => "copy",
            ServerOp::Move => "folder-input",
            ServerOp::Delete => "trash",
        }
    }

    /// "Copying", "Copied".
    fn verbs(self) -> (&'static str, &'static str) {
        match self {
            ServerOp::Copy => ("Copying", "Copied"),
            ServerOp::Move => ("Moving", "Moved"),
            ServerOp::Delete => ("Deleting", "Deleted"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum State {
    Active,
    /// Finished. Downloads say where the file was saved; uploads where it went on the server.
    Done { at: DateTime<Local>, local: Option<PathBuf>, remote: Option<String> },
    Failed { at: DateTime<Local>, error: OpError },
}

const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];
const DOWNLOAD_ATTEMPTS: usize = 1 + RETRY_DELAYS.len();
const RECONNECT_WAIT: Duration = Duration::from_secs(60);

fn retry_delay(job: &Job, error: &OpError, attempt: usize) -> Option<Duration> {
    if matches!(job, Job::Download { .. }) && error.kind == ErrorKind::Connection {
        RETRY_DELAYS.get(attempt.checked_sub(1)?).copied()
    } else {
        None
    }
}

enum Retry {
    Backoff { until: Instant, error: OpError },
    Reconnecting { until: Instant },
}

pub struct Transfer {
    pub id: usize,
    pub job: Job,
    /// The file or folder's name.
    pub name: String,
    pub host: SharedString,
    pub is_dir: bool,
    /// The browser it was started from; asked again for its connection on retry. For a copy
    /// between servers, the one it was dropped on.
    source: WeakEntity<FileBrowser>,
    /// For a copy between servers, the browser it was dragged from.
    copied_from: Option<CopiedFrom>,
    /// Where that connection signed in: a retry runs only on a connection to the same place,
    /// not on one to a Host edited since.
    destination: sftp::Endpoint,
    download_retry: Arc<DownloadRetry>,
    progress: Arc<Progress>,
    /// For a job on the server, the places in its list of the items this attempt finished.
    finished: Arc<Mutex<HashSet<usize>>>,
    pub state: State,
    attempt: usize,
    retry: Option<Retry>,
    /// The panel has shown how it ended. Until then a failure stays counted on the Transfers
    /// entry, and a finished download marks it as new.
    seen: bool,
    /// Part of the current burst of transfers, whose combined progress the Transfers entry
    /// shows. A burst starts when a transfer starts while none is running.
    in_burst: bool,
    /// How fast it is going while it runs.
    rate: Rate,
    /// Cached existence of a finished download's local file; checked off the UI thread when the
    /// panel opens instead of calling `path.exists()` on every render tick.
    local_exists: Option<bool>,
}

/// A running transfer's speed, smoothed so the speed and time left shown don't jump about.
/// Counting starts with the first bytes: time spent queued or listing a folder isn't speed.
#[derive(Default)]
struct Rate {
    /// When the first bytes moved.
    first: Option<Instant>,
    /// The latest sample: when, and the bytes done by then.
    last: Option<(Instant, u64)>,
    /// When the bytes done last went up.
    moved: Option<Instant>,
    /// Bytes per second.
    smoothed: Option<f64>,
}

impl Rate {
    /// How many seconds of samples the smoothed speed mostly reflects.
    const SMOOTHING: f64 = 3.;
    /// Bytes have moved for this long before a speed is shown: a first reading is mostly noise.
    const WARM_UP: Duration = Duration::from_secs(1);
    /// No bytes for this long, and the transfer is stalled rather than slow.
    const STALLED: Duration = Duration::from_secs(5);

    fn sample(&mut self, done: u64, now: Instant) {
        // Falling back to a full download starts a new speed sample.
        if self.last.is_some_and(|(_, before)| done < before) {
            *self = Self::default();
        }
        let Some((at, before)) = self.last else {
            if done > 0 {
                (self.first, self.last, self.moved) = (Some(now), Some((now, done)), Some(now));
            }
            return;
        };
        let elapsed = now.saturating_duration_since(at).as_secs_f64();
        if elapsed < 0.05 {
            return;
        }
        let speed = done.saturating_sub(before) as f64 / elapsed;
        self.smoothed = Some(match self.smoothed {
            None => speed,
            Some(smoothed) => smoothed + (speed - smoothed) * (1. - (-elapsed / Self::SMOOTHING).exp()),
        });
        if done > before {
            self.moved = Some(now);
        }
        self.last = Some((now, done));
    }

    fn stalled(&self, now: Instant) -> bool {
        self.moved.is_some_and(|moved| now.saturating_duration_since(moved) >= Self::STALLED)
    }

    /// Bytes per second, once it has been measured for long enough.
    fn speed(&self, now: Instant) -> Option<f64> {
        let warm = self.first.is_some_and(|first| now.saturating_duration_since(first) >= Self::WARM_UP);
        self.smoothed.filter(|speed| warm && *speed >= 1. && !self.stalled(now))
    }
}

/// "5 s left", "about 3 min left", "about 1 h 20 min left": rounder the further off it is, so
/// it doesn't flicker between close values.
fn time_left(remaining: u64, speed: f64) -> String {
    let secs = (remaining as f64 / speed).ceil() as u64;
    match secs {
        0..=9 => "a few seconds left".into(),
        // Up to where rounding up reaches the next unit: "about 1 min left", not "60 s left".
        10..=55 => format!("{} s left", secs.div_ceil(5) * 5),
        56..=3540 => format!("about {} min left", secs.div_ceil(60)),
        _ => {
            let mins = secs.div_ceil(60);
            match mins % 60 {
                0 => format!("about {} h left", mins / 60),
                m => format!("about {} h {m} min left", mins / 60),
            }
        }
    }
}

impl Transfer {
    fn is_upload(&self) -> bool {
        matches!(self.job, Job::Upload { .. })
    }

    /// A copy, move or delete on the server, rather than a transfer of bytes.
    fn on_server(&self) -> Option<ServerOp> {
        match self.job {
            Job::OnServer { op, .. } => Some(op),
            _ => None,
        }
    }

    fn remote_path(&self) -> String {
        match &self.job {
            Job::Download { remote_path, .. } => remote_path.clone(),
            Job::Upload { remote_dir, name, .. } | Job::CopyFrom { remote_dir, name, .. } => {
                sftp::join(remote_dir, name)
            }
            Job::OnServer { items, .. } => {
                items.first().map(|(from, to)| to.clone().unwrap_or_else(|| from.clone())).unwrap_or_default()
            }
        }
    }

    /// The folders on the server it changes, to list again once it ends.
    fn changed_dirs(&self) -> Vec<String> {
        let mut dirs = vec![];
        match &self.job {
            Job::Upload { remote_dir, .. } | Job::CopyFrom { remote_dir, .. } => dirs.push(remote_dir.clone()),
            Job::OnServer { items, .. } => {
                for (from, to) in items {
                    dirs.extend(sftp::parent(from));
                    dirs.extend(to.as_deref().and_then(sftp::parent));
                }
            }
            Job::Download { .. } => {}
        }
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// Where it happens, to show: the Host, or for a copy between servers "web01 → db02".
    fn place(&self) -> SharedString {
        match &self.copied_from {
            Some(from) => format!("{} → {}", from.host, self.host).into(),
            None => self.host.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Successful,
    Failed,
}

/// What the Transfers entry shows around its icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Activity {
    /// Nothing running.
    Idle,
    /// Running, but no sizes known yet (a folder still being listed).
    Unknown,
    /// Running, this far (0 to 1) through the bytes of the current burst.
    Progress(f32),
}

impl Activity {
    /// Shows the same on the Transfers entry, whose ring and label move in whole percents.
    fn looks_like(self, other: Activity) -> bool {
        match (self, other) {
            (Activity::Progress(a), Activity::Progress(b)) => (a * 100.).round() == (b * 100.).round(),
            (a, b) => a == b,
        }
    }
}

/// Whether opening `path` with the system would run it rather than show it: a program, a
/// script, a shortcut or installer, or (on Linux and macOS) anything executable, which macOS
/// runs in Terminal. A double-clicked remote file like that is shown in its folder instead.
fn runs_when_opened(path: &std::path::Path) -> bool {
    /// Run by an interpreter, where one is installed: Git for Windows runs a .sh on a double-click.
    const SCRIPTS: &[&str] = &[
        "sh", "bash", "zsh", "ksh", "csh", "tcsh", "fish", "py", "pyw", "pyz", "pyzw", "pl", "rb", "php", "lua", "tcl", "jar",
    ];
    const WINDOWS: &[&str] = &[
        "exe", "com", "scr", "pif", "bat", "cmd", "msi", "msp", "mst", "msc", "cpl", "hta", "js", "jse", "vbs", "vbe", "wsf", "wsh",
        "ws", "ps1", "psm1", "psd1", "lnk", "url", "scf", "reg", "inf", "jnlp", "appref-ms", "application", "gadget",
        "settingcontent-ms", "library-ms", "search-ms", "searchconnector-ms", "msu", "ppkg", "wsb", "ahk", "au3", "appx", "appxbundle", "msix", "msixbundle",
        "appinstaller", "chm", "hlp", "iso", "img", "vhd", "vhdx", "diagcab", "rdp", "website", "xll",
        "sct", "wsc", "shs", "shb", "theme", "themepack", "mht", "mhtml", "svg",
        "docm", "dotm", "xlsm", "xltm", "xlam", "xlsb", "pptm", "potm", "ppsm", "ppam", "ppa", "xla", "iqy", "oqy", "rqy", "dqy", "slk", "ade", "adp", "mde", "accde",
    ];
    const MAC: &[&str] = &[
        "app", "command", "tool", "terminal", "pkg", "mpkg", "dmg", "iso", "img", "sparsebundle", "sparseimage", "mobileconfig",
        "scpt", "scptd", "applescript", "osascript", "workflow", "action",
        "fileloc", "inetloc", "webloc",
    ];
    const LINUX: &[&str] = &["desktop", "run", "bin", "appimage", "deb", "rpm", "flatpak", "flatpakref"];
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let listed = if cfg!(windows) {
        WINDOWS
    } else if cfg!(target_os = "macos") {
        MAC
    } else {
        LINUX
    };
    if listed.contains(&ext.as_str()) || SCRIPTS.contains(&ext.as_str()) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
            return true;
        }
    }
    false
}

/// Bytes done over bytes to transfer, as (done, total) per transfer. Transfers whose size
/// isn't known yet are left out; `None` if no size is known at all.
#[cfg(test)]
fn combined_progress(parts: impl Iterator<Item = (u64, u64)>) -> Option<f32> {
    let (done, total) =
        parts.filter(|(_, total)| *total > 0).fold((0u128, 0u128), |(d, t), (done, total)| (d + u128::from(done.min(total)), t + u128::from(total)));
    (total > 0).then_some(done as f32 / total as f32)
}

/// Up to so many transfers, all their rows are built, so Tab goes through every one. A longer list
/// takes milliseconds per frame, or seconds with thousands: then only the rows in view are.
const ALL_ROWS: usize = 40;
/// As [`ALL_ROWS`] while something reads the window's accessibility tree, which has only the rows
/// built. More rows than this would leave the window too slow to use, with a screen reader too.
const ALL_ROWS_READ: usize = 300;

/// Tells the workspace that the counts on the Transfers entry changed.
pub struct TransfersChanged;

pub struct Transfers {
    items: VecDeque<Transfer>,
    next_id: usize,
    open: bool,
    /// When the panel last closed from a click outside it, so the click that closed it doesn't
    /// reopen it when it lands on the Transfers entry.
    closed_at: Option<Instant>,
    filter: Filter,
    ticking: bool,
    /// What the Transfers entry showed at the last repaint from a tick.
    ticked: Activity,
    popup: Popup,
    /// The rows of a long list (see [`ALL_ROWS`]), of which only those in view are built, and the
    /// transfers they are for.
    list: ListState,
    listed: Vec<usize>,
    /// The panel's own focus: it takes the keyboard when it opens, so Tab reaches its controls
    /// and Escape closes it.
    focus: FocusHandle,
    /// What had the keyboard before the panel opened, given it back when the panel closes.
    return_focus: Option<FocusHandle>,
}

impl EventEmitter<TransfersChanged> for Transfers {}

/// Where downloads go: the user's Downloads folder.
pub fn download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Tag every downloaded file as coming from the Internet zone (Mark of the Web) so SmartScreen
/// and Office treat remote downloads like browser downloads, whether opened directly or later
/// from Transfers / Explorer. Failing (FAT32, network shares) is not fatal.
#[cfg(windows)]
fn mark_from_internet(path: &std::path::Path) {
    fn tag_file(file: &std::path::Path) {
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(e) = std::fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            log::warn!("could not mark {} as downloaded from the internet: {e}", file.display());
        }
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else { return };
    if meta.is_file() {
        tag_file(path);
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                tag_file(&entry.path());
            }
        }
    }
}

#[cfg(not(windows))]
fn mark_from_internet(_path: &std::path::Path) {}

impl Transfers {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // A failed download keeps its partial file for a retry. Nothing retries after quitting.
        cx.on_app_quit(|this, _| {
            this.items.iter().for_each(|t| t.download_retry.discard_now());
            sftp::discard_staged();
            async {}
        })
        .detach();
        Self {
            items: VecDeque::new(),
            next_id: 1,
            open: false,
            closed_at: None,
            filter: Filter::All,
            ticking: false,
            ticked: Activity::Idle,
            popup: Popup::default(),
            list: ListState::new(0, ListAlignment::Top, px(100.)),
            listed: vec![],
            focus: cx.focus_handle(),
            return_focus: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Transfers that want attention: running, or failed and not yet looked at.
    pub fn attention(&self) -> usize {
        self.items
            .iter()
            .filter(|t| match t.state {
                State::Active => true,
                State::Failed { .. } => !t.seen,
                State::Done { .. } => false,
            })
            .count()
    }

    /// A download finished while the panel was closed, and the panel hasn't been opened since.
    pub fn new_download(&self) -> bool {
        self.items.iter().any(|t| !t.seen && matches!(t.job, Job::Download { .. }) && matches!(t.state, State::Done { .. }))
    }

    /// How far the current burst of transfers is, for the ring on the Transfers entry.
    pub fn activity(&self) -> Activity {
        let mut active = false;
        let (mut byte_done, mut byte_total) = (0u128, 0u128);
        let (mut op_done, mut op_total) = (0u128, 0u128);
        for t in &self.items {
            if matches!(t.state, State::Active) {
                active = true;
            }
            if !t.in_burst {
                continue;
            }
            let total = t.progress.total.load(Ordering::Relaxed);
            if total == 0 {
                continue;
            }
            let done = match t.state {
                State::Active => t.progress.completed().min(total),
                // Ended (even failed): no longer moving, so it counts as complete.
                _ => total,
            };
            if t.on_server().is_some() {
                op_done += u128::from(done);
                op_total += u128::from(total);
            } else {
                byte_done += u128::from(done);
                byte_total += u128::from(total);
            }
        }
        if !active {
            return Activity::Idle;
        }
        // Bytes when anything moves bytes; items counted on the server don't add up with them.
        if byte_total > 0 {
            Activity::Progress(byte_done as f32 / byte_total as f32)
        } else if op_total > 0 {
            Activity::Progress(op_done as f32 / op_total as f32)
        } else {
            Activity::Unknown
        }
    }

    pub fn has_active(&self) -> bool {
        self.items.iter().any(|t| matches!(t.state, State::Active))
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close_in(window, cx);
            return;
        }
        if self.closed_at.is_some_and(|at| at.elapsed() < Duration::from_millis(300)) {
            return;
        }
        self.open = true;
        self.mark_seen();
        self.refresh_local_exists(cx);
        self.return_focus = window.focused(cx);
        window.focus(&self.focus, cx);
        cx.emit(TransfersChanged);
        cx.notify();
    }

    /// Re-check on a background thread whether finished downloads are still on disk, so opening
    /// the panel reflects moved/deleted files without doing synchronous `stat` calls per render.
    fn refresh_local_exists(&self, cx: &mut Context<Self>) {
        let paths: Vec<(usize, PathBuf)> = self
            .items
            .iter()
            .filter_map(|t| match &t.state {
                State::Done { local: Some(path), .. } => Some((t.id, path.clone())),
                _ => None,
            })
            .collect();
        if paths.is_empty() {
            return;
        }
        let check = cx.background_executor().spawn(async move {
            paths.into_iter().map(|(id, path)| (id, path.exists())).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = check.await;
            let _ = this.update(cx, |this, cx| {
                let mut changed = false;
                for (id, exists) in results {
                    if let Some(ix) = this.transfer_index(id)
                        && matches!(this.items[ix].state, State::Done { local: Some(_), .. })
                        && this.items[ix].local_exists != Some(exists)
                    {
                        this.items[ix].local_exists = Some(exists);
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Escape is the panel's: it is open, has the keyboard, and no menu of its own is open.
    pub fn takes_escape(&self, window: &Window, cx: &gpui::App) -> bool {
        self.open && !self.popup.is_open() && self.focus.contains_focused(window, cx)
    }

    /// Close the panel and give the keyboard back to what had it before, unless something
    /// else took it meanwhile (a click outside the panel lands where it was aimed).
    pub fn close_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
        cx.defer_in(window, |this, window, cx| {
            if this.focus.contains_focused(window, cx)
                && let Some(handle) = this.return_focus.take()
            {
                window.focus(&handle, cx);
            }
        });
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            self.closed_at = Some(Instant::now());
            cx.emit(TransfersChanged);
            cx.notify();
        }
    }

    /// Take the keyboard to the panel itself, off a button that goes away: with the focus on
    /// one no longer drawn, the keyboard would go to the Session behind, Escape included.
    fn keep_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn mark_seen(&mut self) {
        for t in &mut self.items {
            if !matches!(t.state, State::Active) {
                t.seen = true;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        job: Job,
        name: String,
        is_dir: bool,
        host: SharedString,
        source: WeakEntity<FileBrowser>,
        remote: Arc<Remote>,
        cx: &mut Context<Self>,
    ) {
        self.start_with(job, name, is_dir, host, source, None, remote, cx);
    }

    /// Copy `path` from the server of the browser `from` into `remote_dir` of the one dropped
    /// on (`source`, connected through `remote`), named `name`.
    #[allow(clippy::too_many_arguments)]
    pub fn start_copy_from(
        &mut self,
        from: CopiedFrom,
        path: String,
        remote_dir: String,
        name: String,
        replace: bool,
        is_dir: bool,
        host: SharedString,
        source: WeakEntity<FileBrowser>,
        remote: Arc<Remote>,
        cx: &mut Context<Self>,
    ) {
        let job = Job::CopyFrom { path, remote_dir, name: name.clone(), replace };
        self.start_with(job, name, is_dir, host, source, Some(from), remote, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn start_with(
        &mut self,
        job: Job,
        name: String,
        is_dir: bool,
        host: SharedString,
        source: WeakEntity<FileBrowser>,
        copied_from: Option<CopiedFrom>,
        remote: Arc<Remote>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        // Newest first.
        self.items.push_front(Transfer {
            id,
            job,
            name,
            host,
            is_dir,
            source,
            copied_from,
            destination: remote.endpoint.clone(),
            download_retry: Arc::default(),
            progress: Arc::default(),
            finished: Arc::default(),
            state: State::Active,
            attempt: 1,
            retry: None,
            seen: false,
            in_burst: false,
            rate: Rate::default(),
            local_exists: None,
        });
        self.run(id, remote, cx);
    }

    pub fn start_downloads(
        &mut self,
        entries: Vec<Entry>,
        dir: PathBuf,
        host: SharedString,
        source: WeakEntity<FileBrowser>,
        remote: Arc<Remote>,
        cx: &mut Context<Self>,
    ) {
        if !self.has_active() {
            for t in &mut self.items {
                t.in_burst = false;
            }
        }
        let first = self.next_id;
        let mut requests = Vec::with_capacity(entries.len());
        let mut started = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = self.next_id;
            self.next_id += 1;
            let progress = Arc::new(Progress::default());
            // Count queued bytes straight away. The download checks each size again.
            progress.total.store(entry.size.unwrap_or(0), Ordering::Relaxed);
            progress.waiting.store(1, Ordering::Relaxed);
            // Shared with the row, so a retry resumes what this attempt got (see `run`).
            let download_retry = Arc::<DownloadRetry>::default();
            requests.push(DownloadRequest { id, path: entry.path.clone(), progress: progress.clone(), retry: download_retry.clone() });
            let is_dir = entry.is_dir();
            started.push(Transfer {
                id,
                job: Job::Download { remote_path: entry.path, dir: dir.clone(), open_after: false },
                name: entry.name,
                host: host.clone(),
                is_dir,
                source: source.clone(),
                copied_from: None,
                destination: remote.endpoint.clone(),
                progress,
                finished: Arc::default(),
                state: State::Active,
                seen: false,
                in_burst: true,
                rate: Rate::default(),
                download_retry,
                attempt: 1,
                retry: None,
                local_exists: None,
            });
        }
        let ids = first..self.next_id;
        started.into_iter().for_each(|t| self.items.push_front(t));
        let (mut send, receive) = futures::channel::mpsc::channel(128);
        let task = sftp::spawn(async move {
            let outcomes = remote.download_many(&dir, requests);
            futures::pin_mut!(outcomes);
            while let Some((id, result)) = outcomes.next().await {
                // As for a single download: marked from the Internet zone before it shows as done.
                if let Ok(path) = &result {
                    mark_from_internet(path);
                }
                let _ = send.send((id, result)).await;
            }
        });
        cx.spawn(async move |this, cx| {
            let mut chunks = receive.ready_chunks(64);
            while let Some(chunk) = chunks.next().await {
                let _ = this.update(cx, |this, cx| {
                    for (id, result) in chunk {
                        this.finish_item(id, result.map(|path| (Some(path), None)), cx);
                    }
                    cx.emit(TransfersChanged);
                    cx.notify();
                });
            }
            if let Err(err) = task.await {
                let _ = this.update(cx, |this, cx| {
                    for id in ids {
                        if let Some(ix) = this.transfer_index(id)
                            && matches!(this.items[ix].state, State::Active)
                        {
                            this.finish_item(id, Err(err.clone()), cx);
                        }
                    }
                    cx.emit(TransfersChanged);
                    cx.notify();
                });
            }
        }).detach();
        self.tick(cx);
        cx.emit(TransfersChanged);
        cx.notify();
    }

    fn run(&mut self, id: usize, remote: Arc<Remote>, cx: &mut Context<Self>) {
        // Nothing else running: this one starts a new burst.
        if !self.items.iter().any(|t| t.id != id && matches!(t.state, State::Active)) {
            for t in &mut self.items {
                t.in_burst = false;
            }
        }
        let Some(ix) = self.transfer_index(id) else { return };
        let t = &mut self.items[ix];
        t.in_burst = true;
        let progress = Arc::new(Progress::default());
        t.progress = progress.clone();
        let finished = Arc::<Mutex<HashSet<usize>>>::default();
        t.finished = finished.clone();
        t.rate = Rate::default();
        t.local_exists = None;
        t.state = State::Active;
        t.retry = None;
        t.seen = false;
        let job = t.job.clone();
        let download_retry = t.download_retry.clone();
        // A copy between servers needs the other one's connection too.
        let from = match &t.copied_from {
            Some(from) => match copy_source(from, cx) {
                Ok(remote) => Some(remote),
                Err(error) => {
                    self.finish(id, Err(error), cx);
                    return;
                }
            },
            None => None,
        };
        let task = sftp::spawn(async move {
            match job {
                Job::Download { remote_path, dir, .. } => {
                    let path = remote.download_with_retry(&remote_path, &dir, &progress, &download_retry).await?;
                    // Mark every remote download from the Internet zone before the user can open it.
                    mark_from_internet(&path);
                    Ok((Some(path), None))
                }
                Job::Upload { local, remote_dir, name, replace } => {
                    remote.upload(&local, &remote_dir, &name, replace, &progress).await.map(|p| (None, Some(p)))
                }
                Job::OnServer { op, items, replace } => {
                    remote.run_on_server(op, &items, replace, &progress, &finished).await?;
                    // A copy or move shows where its first item went.
                    Ok((None, items.first().and_then(|(_, to)| to.clone())))
                }
                Job::CopyFrom { path, remote_dir, name, replace } => {
                    let Some(from) = from else { return Err(OpError::new(ErrorKind::Other, "Nothing to copy from.")) };
                    from.copy_to(&path, &remote, &remote_dir, &name, replace, &progress).await.map(|p| (None, Some(p)))
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r);
            let _ = this.update(cx, |this, cx| this.finish(id, result, cx));
        })
        .detach();
        self.tick(cx);
        cx.emit(TransfersChanged);
        cx.notify();
    }

    fn finish(&mut self, id: usize, result: Result<(Option<PathBuf>, Option<String>), OpError>, cx: &mut Context<Self>) {
        self.finish_item(id, result, cx);
        cx.emit(TransfersChanged);
        cx.notify();
    }

    fn transfer_index(&self, id: usize) -> Option<usize> {
        // IDs increase on insert, and rows are always kept newest first.
        self.items.binary_search_by(|t| id.cmp(&t.id)).ok()
    }

    fn finish_item(&mut self, id: usize, result: Result<(Option<PathBuf>, Option<String>), OpError>, cx: &mut Context<Self>) {
        let Some(ix) = self.transfer_index(id) else { return };
        let t = &mut self.items[ix];
        t.retry = None;
        let at = Local::now();
        match result {
            Ok((local, remote)) => {
                let opened = matches!(t.job, Job::Download { open_after: true, .. });
                if let (true, Some(path)) = (opened, &local) {
                    // The server chose its name and content: a program is shown, not run.
                    if runs_when_opened(path) {
                        cx.reveal_path(path);
                    } else {
                        cx.open_with_system(path);
                    }
                }
                // New, unless the panel shows it finishing or it opened right away.
                t.seen = self.open || opened;
                t.local_exists = local.as_ref().map(|_| true);
                t.state = State::Done { at, local, remote };
            }
            Err(error) => {
                let error = if matches!(t.job, Job::Download { .. }) && error.kind == ErrorKind::Connection {
                    t.progress.check().err().unwrap_or(error)
                } else {
                    error
                };
                if let Some(delay) = retry_delay(&t.job, &error, t.attempt)
                    && t.source.upgrade().is_some()
                {
                    t.retry = Some(Retry::Backoff { until: Instant::now() + delay, error });
                    cx.notify();
                    return;
                }
                // Seen already if the panel is open while it fails.
                t.seen = self.open || error.kind == ErrorKind::Canceled;
                if error.kind == ErrorKind::Canceled {
                    t.download_retry = Arc::default();
                }
                t.state = State::Failed { at, error };
            }
        }
        // The browser shows the change when it is in a folder that changed. Before a failed
        // job forgets its finished items, which changed folders too.
        let dirs = t.changed_dirs();
        if !dirs.is_empty() && let Some(browser) = t.source.upgrade() {
            browser.update(cx, |b, cx| dirs.iter().for_each(|dir| b.changed_on_server(dir, cx)));
        }
        // A retry takes the items that failed or weren't reached.
        if let (State::Failed { .. }, Job::OnServer { items, .. }) = (&t.state, &mut t.job) {
            let finished = std::mem::take(&mut *t.finished.lock().unwrap_or_else(|e| e.into_inner()));
            let mut place = 0..;
            items.retain(|_| place.next().is_some_and(|i| !finished.contains(&i)));
        }
    }

    /// Repaint progress a few times a second while anything is running.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let active = this
                    .update(cx, |this, cx| {
                        let now = Instant::now();
                        let due: Vec<_> = this.items.iter().filter_map(|t| match &t.retry {
                            Some(Retry::Backoff { until, .. }) if now >= *until => Some(t.id),
                            Some(Retry::Reconnecting { .. }) => Some(t.id),
                            _ => None,
                        }).collect();
                        for id in due {
                            this.retry(id, cx);
                        }
                        for t in this.items.iter_mut().filter(|t| matches!(t.state, State::Active)) {
                            t.rate.sample(t.progress.done.load(Ordering::Relaxed), now);
                        }
                        // Each repaint redraws the whole window, so only repaint when something
                        // shown moved: the open panel's byte counts, or the ring by a percent.
                        let activity = this.activity();
                        if this.open || !activity.looks_like(this.ticked) {
                            this.ticked = activity;
                            cx.notify();
                        }
                        let active = this.has_active();
                        if !active {
                            this.ticking = false;
                        }
                        active
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn cancel(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(ix) = self.transfer_index(id) {
            let t = &self.items[ix];
            t.progress.cancel();
            if t.retry.is_some() {
                self.finish(id, Err(OpError::canceled()), cx);
            } else {
                cx.notify();
            }
        }
    }

    pub fn retry(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(ix) = self.transfer_index(id) else { return };
        let t = &mut self.items[ix];
        let retry = t.retry.take();
        if retry.is_none() && !matches!(t.state, State::Failed { .. }) {
            return;
        }
        if retry.is_some() && let Err(error) = t.progress.check() {
            self.finish(id, Err(error), cx);
            return;
        }
        match &retry {
            Some(Retry::Backoff { .. }) => t.attempt += 1,
            None => {
                t.attempt = 1;
                t.progress = Arc::default();
            }
            Some(Retry::Reconnecting { .. }) => {}
        }
        let browser = t.source.upgrade();
        if let Some(remote) = browser.as_ref().and_then(|b| b.read(cx).remote()).filter(|r| r.is_connected()) {
            // Signed in somewhere else since (the Host was edited): not where this started.
            if remote.endpoint.route != t.destination.route {
                t.retry = None;
                t.seen = self.open;
                t.state = State::Failed {
                    at: Local::now(),
                    error: OpError::new(
                        ErrorKind::Connection,
                        format!(
                            "{} now connects to {}, not {} where this started. Start it again there to retry.",
                            t.host, remote.endpoint.route, t.destination.route
                        ),
                    ),
                };
                cx.emit(TransfersChanged);
                cx.notify();
                return;
            }
            self.run(id, remote, cx);
            return;
        }
        if let Some(browser) = browser && matches!(t.job, Job::Download { .. }) {
            match retry {
                Some(Retry::Reconnecting { until }) => {
                    if Instant::now() < until && browser.read(cx).is_connecting() {
                        t.retry = Some(Retry::Reconnecting { until });
                        return;
                    }
                }
                _ => {
                    t.state = State::Active;
                    t.retry = Some(Retry::Reconnecting { until: Instant::now() + RECONNECT_WAIT });
                    browser.update(cx, |_, cx| cx.emit(BrowserEvent::ReconnectForTransfer));
                    self.tick(cx);
                    cx.emit(TransfersChanged);
                    cx.notify();
                    return;
                }
            }
        }
        t.seen = self.open;
        t.state = State::Failed {
            at: Local::now(),
            error: OpError::new(ErrorKind::Connection, format!("Not connected. Reconnect to {} to retry.", t.host)),
        };
        cx.emit(TransfersChanged);
        cx.notify();
    }

    pub fn remove(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_focus(window, cx);
        self.items.retain(|t| t.id != id || matches!(t.state, State::Active));
        if self.items.is_empty() {
            self.close_in(window, cx);
        }
        cx.emit(TransfersChanged);
        cx.notify();
    }

    /// Forget finished transfers. Downloaded files stay where they are.
    pub fn clear_finished(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_focus(window, cx);
        self.items.retain(|t| match self.filter {
            Filter::All => matches!(t.state, State::Active),
            Filter::Successful => !matches!(t.state, State::Done { .. }),
            Filter::Failed => !matches!(t.state, State::Failed { .. }),
        });
        if self.items.is_empty() {
            self.close_in(window, cx);
        }
        cx.emit(TransfersChanged);
        cx.notify();
    }

    fn counts(&self) -> (usize, usize, usize) {
        let (mut ok, mut failed) = (0, 0);
        for t in &self.items {
            match t.state {
                State::Done { .. } => ok += 1,
                State::Failed { .. } => failed += 1,
                State::Active => {}
            }
        }
        (self.items.len(), ok, failed)
    }

    fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn copy_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let _ = crate::export::copy_file_to_clipboard(&path, cx);
    }

    fn show_on_server(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.transfer_index(id) else { return };
        let t = &self.items[ix];
        let path = match &t.state {
            State::Done { remote: Some(remote), .. } => remote.clone(),
            _ => t.remote_path(),
        };
        if let Some(browser) = t.source.upgrade() {
            browser.update(cx, |b, cx| b.reveal(&path, cx));
        }
        self.close_in(window, cx);
    }
}

/// The connection a copy between servers copies from: the browser it was dragged from, still
/// connected to where it was then.
fn copy_source(from: &CopiedFrom, cx: &gpui::App) -> Result<Arc<Remote>, OpError> {
    let remote = from.browser.upgrade().and_then(|b| b.read(cx).remote()).filter(|r| r.is_connected());
    let Some(remote) = remote else {
        return Err(OpError::new(ErrorKind::Connection, format!("Not connected. Reconnect to {} to retry.", from.host)));
    };
    if remote.endpoint.route != from.endpoint.route {
        let message = format!(
            "{} now connects to {}, not {} where this started. Start it again there to retry.",
            from.host, remote.endpoint.route, from.endpoint.route
        );
        return Err(OpError::new(ErrorKind::Connection, message));
    }
    Ok(remote)
}

/// "2m ago", "3h ago", or the date for older ones.
fn ago(at: DateTime<Local>) -> String {
    let secs = (Local::now() - at).num_seconds().max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86399 => format!("{}h ago", secs / 3600),
        _ => at.format("%Y-%m-%d %H:%M").to_string(),
    }
}

/// A compact icon button for the panel's rows and header, with its name as a tooltip.
fn row_button(id: impl Into<gpui::ElementId>, icon: &str, tip: &'static str, p: AppPalette) -> gpui::Stateful<gpui::Div> {
    icon_button_sized(id, icon, tip, IconButtonSize::Compact, true, p)
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
}

impl Transfers {
    /// Have the list show the transfers `ids`, keeping how far it is scrolled.
    fn list_rows(&mut self, ids: Vec<usize>) {
        if ids == self.listed {
            return;
        }
        let (old, new) = changed_rows(&self.listed, &ids);
        // At its top, it stays there: new transfers come in above the others.
        let top = self.list.logical_scroll_top();
        let at_top = top.item_ix == 0 && top.offset_in_item == px(0.);
        self.list.splice(old, new);
        if at_top {
            self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
        }
        self.listed = ids;
    }

    fn row(&self, id: usize, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(self.render_row(&self.items[self.transfer_index(id)?], p, cx))
    }

    fn render_row(&self, t: &Transfer, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let id = t.id;
        let done = t.progress.completed();
        let total = t.progress.total.load(Ordering::Relaxed);
        let server_op = t.on_server();
        let verb = match server_op {
            Some(op) => op.verbs().1,
            None if matches!(t.job, Job::CopyFrom { .. }) => "Copied",
            None if t.is_upload() => "Uploaded",
            None => "Downloaded",
        };
        let (icon, color) = match &t.state {
            State::Active if matches!(t.job, Job::CopyFrom { .. }) => ("copy", p.brand),
            State::Active => (server_op.map_or(if t.is_upload() { "upload" } else { "download" }, ServerOp::icon), p.brand),
            State::Done { .. } => ("circle-check", p.success),
            State::Failed { error, .. } if error.kind == ErrorKind::Canceled => ("circle-x", p.text_faint),
            State::Failed { .. } => ("circle-alert", p.danger),
        };
        let local_exists = t.local_exists;
        let waiting = done == 0 && t.progress.waiting.load(Ordering::Relaxed) > 0;
        let now = Instant::now();
        // While it runs: how fast, and how long until it's done once the size is known.
        let pace = match (t.rate.speed(now), t.rate.stalled(now)) {
            (_, true) if matches!(t.job, Job::Download { .. }) => " · waiting for data".to_string(),
            (_, true) => " · stalled".to_string(),
            (Some(speed), _) if total > done => {
                format!(" · {}/s · {}", format_size(speed.round() as u64), time_left(total - done, speed))
            }
            (Some(speed), _) => format!(" · {}/s", format_size(speed.round() as u64)),
            (None, _) => String::new(),
        };
        let detail: SharedString = match (&t.state, server_op) {
            (State::Active, Some(op)) if total > 1 => format!("{} · {done} of {total} · {}", op.verbs().0, t.host).into(),
            (State::Active, Some(op)) => format!("{}… · {}", op.verbs().0, t.host).into(),
            (State::Done { at, .. }, Some(_)) => {
                let what = if total > 1 { format!("{verb} {total} items") } else { verb.to_string() };
                format!("{what} {} · {}", ago(*at), t.host).into()
            }
            (state, _) => match state {
            State::Active if let Some(retry) = &t.retry => match retry {
                Retry::Backoff { until, error } => {
                    let secs = until.saturating_duration_since(now).as_millis().div_ceil(1000);
                    let attempt = t.attempt + 1;
                    format!("Retrying in {secs} s (attempt {attempt} of {DOWNLOAD_ATTEMPTS}) · {}", error.message).into()
                }
                Retry::Reconnecting { .. } => format!("Reconnecting to {}…", t.host).into(),
            },
            State::Active if waiting => format!("Waiting for other transfers · {}", t.place()).into(),
            State::Active if total > 0 => {
                format!("{} of {}{pace} · {}", format_size(done), format_size(total), t.place()).into()
            }
            State::Active => format!("{}{pace} · {}", format_size(done), t.place()).into(),
            State::Done { at, .. } if local_exists == Some(false) => {
                format!("Moved or deleted · {verb} {}", ago(*at)).into()
            }
            State::Done { at, .. } => format!("{} · {verb} {} · {}", format_size(total), ago(*at), t.place()).into(),
            State::Failed { error, .. } => error.message.clone().into(),
            },
        };
        let failed = matches!(t.state, State::Failed { .. });
        let tip: SharedString = format!("{}:{}", t.host, t.remote_path()).into();
        let view = cx.entity().downgrade();

        let mut actions = div().flex().flex_shrink_0().items_center().gap(px(1.));
        match &t.state {
            State::Active => {
                actions = actions.child(
                    row_button(("cancel", id), "x", "Cancel", p)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.keep_focus(window, cx);
                            this.cancel(id, cx)
                        })),
                );
            }
            State::Done { local: Some(path), .. } if local_exists == Some(true) => {
                let (a, b, c) = (path.clone(), path.clone(), path.clone());
                actions = actions
                    .child(row_button(("reveal", id), "folder-open", "Show in folder", p).on_click(cx.listener(
                        move |_, _: &ClickEvent, _, cx| cx.reveal_path(&a),
                    )))
                    .when(!t.is_dir, |el| {
                        el.child(row_button(("open", id), "external-link", "Open file", p).on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                if runs_when_opened(&b) {
                                    cx.reveal_path(&b);
                                } else {
                                    cx.open_with_system(&b);
                                }
                            },
                        )))
                    })
                    // Only Windows can put the file itself on the clipboard so far.
                    .child(row_button(("copy-file", id), "copy", if cfg!(windows) { "Copy file" } else { "Copy path" }, p).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| this.copy_file(c.clone(), cx),
                    )));
            }
            State::Done { remote: Some(_), .. } => {
                actions = actions.child(row_button(("show", id), "folder-open", "Show on server", p).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| this.show_on_server(id, window, cx),
                )));
            }
            State::Failed { .. } => {
                actions = actions
                    .child(row_button(("retry", id), "refresh-cw", "Retry", p).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.keep_focus(window, cx);
                            this.retry(id, cx)
                        },
                    )))
                    .child(row_button(("remove", id), "trash", "Remove from list", p).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| this.remove(id, window, cx),
                    )));
            }
            _ => {}
        }
        // More: copy paths, remove.
        let local = match &t.state {
            State::Done { local, .. } => local.clone(),
            _ => None,
        };
        let remote_path = t.remote_path();
        let host = t.host.clone();
        let error = match &t.state {
            State::Failed { error, .. } => Some(error.message.clone()),
            _ => None,
        };
        let active = matches!(t.state, State::Active);
        actions = actions.child(row_button(("more", id), "ellipsis", "More", p).on_click(cx.listener(
            move |this, event: &ClickEvent, window, cx| {
                let (view, local, remote_path, host, error) =
                    (view.clone(), local.clone(), remote_path.clone(), host.clone(), error.clone());
                this.popup = Popup::open(event.position(), |this: &mut Self, _| &mut this.popup, window, cx, move |mut menu, _, _| {
                    if let Some(local) = local {
                        let text = local.display().to_string();
                        menu = menu.item(popup::item("Copy path", None, &view, move |this, _, cx| {
                            this.copy_text(text.clone(), cx)
                        }));
                    }
                    let server = format!("{host}:{remote_path}");
                    menu = menu.item(popup::item("Copy server path", None, &view, move |this, _, cx| {
                        this.copy_text(server.clone(), cx)
                    }));
                    if let Some(error) = error {
                        menu = menu.item(popup::item("Copy error", None, &view, move |this, _, cx| {
                            this.copy_text(error.clone(), cx)
                        }));
                    }
                    if !active {
                        menu = menu.separator().item(popup::item("Remove from list", None, &view, move |this, window, cx| {
                            this.remove(id, window, cx)
                        }));
                    }
                    menu
                });
                cx.notify();
            },
        )));

        let fraction = (total > 0).then(|| (done as f32 / total as f32).clamp(0., 1.));
        // Read out as one item: its name and how it is doing; its buttons follow.
        let label = format!("{}, {detail}", t.name);
        let reduce_motion = cx.reduce_motion();
        div()
            .id(("transfer", id))
            .role(gpui::Role::ListItem)
            .aria_label(label)
            .flex_shrink_0()
            .px(px(8.))
            .py(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(p.corner(8.))
            .hover(|s| s.bg(p.hover))
            .child(icon_el(icon, 17., color))
            .child(
                div()
                    .id(("transfer-text", id))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(crate::theme::MEDIUM)
                            .text_color(p.text)
                            .child(t.name.clone()),
                    )
                    // While it runs, one line: sizes and speeds changing each second would
                    // otherwise wrap and unwrap it. The tooltip has the rest.
                    .child(
                        crate::ui::widgets::tabular(div())
                            .map(|el| if active { el.whitespace_nowrap().truncate() } else { el.whitespace_normal() })
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(if failed && color == p.danger { p.danger } else { p.text_faint })
                            .child(detail),
                    )
                    .when(active, |el| {
                        // Queued behind other transfers, nothing moves: the bar sits empty.
                        let shown = if waiting { Some(0.) } else { fraction };
                        el.child(
                            div()
                                .id(("transfer-progress", id))
                                .role(gpui::Role::ProgressIndicator)
                                .aria_label(match server_op {
                                    Some(_) => "Progress",
                                    None if matches!(t.job, Job::CopyFrom { .. }) => "Copy progress",
                                    None if t.is_upload() => "Upload progress",
                                    None => "Download progress",
                                })
                                .aria_min_numeric_value(0.)
                                .aria_max_numeric_value(100.)
                                .when_some(shown, |el, f| el.aria_numeric_value((f64::from(f) * 100.).round()))
                                .mt(px(3.))
                                .child(progress_bar(("transfer-bar", id), shown, 3., p.border, p.brand, reduce_motion)),
                        )
                    })
                    // The bar's room stays once it is done, so the row (and the panel's top,
                    // which is anchored at its bottom) doesn't move as a transfer ends.
                    .when(!active, |el| el.child(div().mt(px(3.)).h(px(3.)))),
            )
            .child(actions)
            .into_any_element()
    }
}

impl Render for Transfers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.global::<Appearance>().app;
        if !self.open {
            return div().into_any_element();
        }
        let (all, ok, failed) = self.counts();
        // The counts keep the digits of the largest, so the chips stay put while they go up.
        let digits = all.to_string().len();
        let chosen = self.filter;
        let chip = |id: &'static str, label: &str, count: usize, filter: Filter, cx: &mut Context<Self>| {
            let selected = chosen == filter;
            div()
                .id(id)
                .role(gpui::Role::RadioButton)
                .aria_label(format!("{label}, {count}"))
                .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
                .tab_index(0)
                .focus_visible(move |s| focus_outline(s, p.focus))
                .h(px(24.))
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(p.corner(7.))
                .border_1()
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(crate::theme::MEDIUM)
                .when(selected, |el| el.bg(p.brand_soft).border_color(p.brand.opacity(0.6)).text_color(p.active_text))
                .when(!selected, |el| el.border_color(p.border).text_color(p.text_muted).hover(|s| s.bg(p.hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.filter = filter;
                    cx.notify();
                }))
                .child(label.to_string())
                .child(
                    crate::ui::widgets::tabular(div())
                        .text_color(if selected { p.active_text } else { p.text_faint })
                        .child(format!("{count:\u{2007}<digits$}")),
                )
        };
        let shown: Vec<usize> = self
            .items
            .iter()
            .filter(|t| match self.filter {
                Filter::All => true,
                Filter::Successful => matches!(t.state, State::Done { .. }),
                Filter::Failed => matches!(t.state, State::Failed { .. }),
            })
            .map(|t| t.id)
            .collect();
        let empty = shown.is_empty();
        let empty_label = match self.filter {
            Filter::All => "No transfers yet.",
            Filter::Successful => "No successful transfers.",
            Filter::Failed => "No failed transfers.",
        };
        // Reserve space for the title bar, sidebar footer, panel heading, filters and actions
        // on shorter windows; a full-size window shows up to 440px of transfer rows.
        let list_height = (f32::from(window.bounds().size.height) - 260.).clamp(80., 440.);
        let rows = div().id("transfers-list").role(gpui::Role::List).aria_label("Transfers");
        let all_rows = if window.is_a11y_active() { ALL_ROWS_READ } else { ALL_ROWS };
        let rows = if shown.len() <= all_rows {
            self.listed.clear();
            let built: Vec<AnyElement> = shown.iter().filter_map(|id| self.row(*id, p, cx)).collect();
            rows.max_h(px(list_height)).overflow_y_scroll().p(px(4.)).flex().flex_col().gap(px(1.)).children(built).when(empty, |el| {
                el.child(div().py(px(28.)).text_center().text_size(px(12.)).text_color(p.text_faint).child(empty_label))
            })
        } else {
            self.list_rows(shown);
            let row = cx.processor(move |this, ix: usize, _, cx| {
                let row = this.listed.get(ix).and_then(|id| this.row(*id, p, cx));
                div().w_full().pb(px(1.)).children(row).into_any_element()
            });
            // Far more rows than fit: it is always as tall as it can be.
            rows.child(list(self.list.clone(), row).h(px(list_height)).p(px(4.)))
        };
        // Whether "Clear" has anything to remove under the current filter.
        let finished = self.items.iter().any(|t| match self.filter {
            Filter::All => !matches!(t.state, State::Active),
            Filter::Successful => matches!(t.state, State::Done { .. }),
            Filter::Failed => matches!(t.state, State::Failed { .. }),
        });
        div()
            .id("transfers-panel")
            .track_focus(&self.focus)
            .role(gpui::Role::Dialog)
            .aria_label("Transfers")
            .occlude()
            .w_full()
            .flex()
            .flex_col()
            .rounded(p.corner(14.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            // A click on a button leaves the keyboard with the panel, not on a button that may go
            // away as its transfer ends.
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                if !this.popup.is_open() {
                    this.keep_focus(window, cx);
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                if !this.popup.is_open() {
                    this.close_in(window, cx);
                }
            }))
            .child(
                div()
                    .pl(px(14.))
                    .pr(px(8.))
                    .pt(px(10.))
                    .pb(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon_el("download", 15., p.text_muted))
                    .child(div().flex_1().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("Transfers"))
                    .child(
                        row_button("transfers-close", "x", "Close", p)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_in(window, cx))),
                    ),
            )
            .child(
                div()
                    .id("transfers-filter")
                    .role(gpui::Role::RadioGroup)
                    .aria_label("Show")
                    .px(px(12.))
                    .pb(px(8.))
                    .flex()
                    .gap(px(6.))
                    .child(chip("filter-all", "All", all, Filter::All, cx))
                    .child(chip("filter-ok", "Successful", ok, Filter::Successful, cx))
                    .child(chip("filter-failed", "Failed", failed, Filter::Failed, cx)),
            )
            .child(div().h(px(1.)).bg(p.border))
            .child(rows)
            // There while the list has anything, faded until something finishes, so the panel
            // doesn't grow (and its top move) when the first transfer ends.
            .when(!self.items.is_empty(), |el| {
                let label = match self.filter {
                    Filter::All => "Clear finished",
                    Filter::Successful => "Clear successful",
                    Filter::Failed => "Clear failed",
                };
                el.child(div().h(px(1.)).bg(p.border)).child(
                    div().px(px(8.)).py(px(7.)).flex().items_center().child(
                        div()
                            .id("transfers-clear")
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .px(px(4.))
                            .rounded(p.corner(5.))
                            .text_size(px(11.5))
                            .text_color(if finished { p.text_faint } else { crate::ui::widgets::disabled_color(p) })
                            .when(finished, |el| {
                                el.tab_index(0)
                                    .focus_visible(move |s| focus_outline(s, p.focus))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(p.text))
                                    .tooltip(|window, cx| Tooltip::new("Removes them from this list. Downloaded files are kept.").build(window, cx))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.clear_finished(window, cx)))
                            })
                            .child(label),
                    ),
                )
            })
            .children(self.popup.render())
            .into_any_element()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod keyboard_tests {
    use super::*;
    use crate::ui::terminal_view::headless;
    use gpui::{AnyWindowHandle, App, Entity};

    fn failed(id: usize) -> Transfer {
        Transfer {
            id,
            job: Job::Upload { local: "a.txt".into(), remote_dir: "/srv".into(), name: "a.txt".into(), replace: false },
            name: "a.txt".into(),
            host: "web01".into(),
            is_dir: false,
            source: WeakEntity::new_invalid(),
            copied_from: None,
            destination: Default::default(),
            download_retry: Arc::default(),
            progress: Arc::default(),
            finished: Arc::default(),
            state: State::Failed { at: Local::now(), error: OpError::new(ErrorKind::Other, "Failed") },
            attempt: 1,
            retry: None,
            seen: true,
            in_burst: false,
            rate: Rate::default(),
            local_exists: None,
        }
    }

    /// Run `test` on the open panel with two failed transfers, in a headless window.
    fn on_an_open_panel(test: impl FnOnce(AnyWindowHandle, &Entity<Transfers>, &mut App) + 'static) {
        let build = |window: &mut Window, cx: &mut Context<Transfers>| {
            let mut panel = Transfers::new(cx);
            panel.items = [failed(2), failed(1)].into();
            panel.toggle(window, cx);
            panel
        };
        headless::in_window(400., build, test);
    }

    /// The button pressed goes with its row; Escape used to go to the Session behind the panel.
    #[test]
    fn removing_a_transfer_keeps_the_keyboard_in_the_panel() {
        on_an_open_panel(|window, panel, cx| {
            // Close, the three filters, then the first row's Retry and Remove.
            (0..6).for_each(|_| headless::press_key(window, "tab", cx));
            headless::press_key(window, "enter", cx);
            assert_eq!(panel.read(cx).items.len(), 1);
            cx.update_window(window, |_, window, cx| assert!(panel.read(cx).takes_escape(window, cx))).unwrap();
        });
    }

    /// Items of a job on the server finish in any order, so they needn't be the first ones.
    #[test]
    fn a_retry_takes_the_items_that_did_not_finish() {
        on_an_open_panel(|_, panel, cx| {
            panel.update(cx, |panel, cx| {
                let item = |i: usize| (format!("/srv/{i}"), None);
                panel.items[0].job = Job::OnServer { op: ServerOp::Delete, items: (0..5).map(item).collect(), replace: false };
                let left = |panel: &Transfers| match &panel.items[0].job {
                    Job::OnServer { items, .. } => items.clone(),
                    job => panic!("another job: {job:?}"),
                };
                let failed = || Err(OpError::new(ErrorKind::Other, "Failed"));
                panel.items[0].finished.lock().unwrap().extend([0, 3]);
                panel.finish_item(2, failed(), cx);
                assert_eq!(left(panel), [1, 2, 4].map(item));
                // Failed again before any finished: all of them are still to do.
                panel.finish_item(2, failed(), cx);
                assert_eq!(left(panel), [1, 2, 4].map(item));
            });
        });
    }

    #[test]
    fn a_click_leaves_the_keyboard_with_the_panel() {
        on_an_open_panel(|window, panel, cx| {
            // On the All filter, which takes the keyboard when it is pressed.
            headless::press_mouse(window, gpui::point(px(30.), px(52.)), cx);
            cx.update_window(window, |_, window, cx| assert!(panel.read(cx).focus.is_focused(window))).unwrap();
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_transient_download_failures_get_two_retries() {
        use super::{DOWNLOAD_ATTEMPTS, Duration, ErrorKind, Job, OpError, retry_delay};

        let download = Job::Download { remote_path: "/file".into(), dir: "/tmp".into(), open_after: false };
        let upload = Job::Upload { local: "file".into(), remote_dir: "/".into(), name: "file".into(), replace: false };
        let disconnected = OpError::new(ErrorKind::Connection, "Connection lost");
        assert_eq!(retry_delay(&download, &disconnected, 1), Some(Duration::from_secs(2)));
        assert_eq!(retry_delay(&download, &disconnected, 2), Some(Duration::from_secs(5)));
        assert_eq!(retry_delay(&download, &disconnected, DOWNLOAD_ATTEMPTS), None);
        assert_eq!(retry_delay(&upload, &disconnected, 1), None);
        for kind in [ErrorKind::PermissionDenied, ErrorKind::NotFound, ErrorKind::Local, ErrorKind::Canceled] {
            assert_eq!(retry_delay(&download, &OpError::new(kind, "Permanent error"), 1), None);
        }
    }

    #[test]
    fn downloaded_programs_are_shown_not_run() {
        let dir = std::env::temp_dir().join(format!("komando-open-{}", crate::model::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, b"x").unwrap();
            path
        };
        assert!(!runs_when_opened(&file("report.pdf")));
        assert!(!runs_when_opened(&file("notes.txt")));
        assert!(!runs_when_opened(&file("backup.tar.gz")));
        // Windows runs these too, where an interpreter is installed for them.
        for script in ["deploy.sh", "report.PL", "tool.rb", "index.php"] {
            assert!(runs_when_opened(&file(script)), "{script}");
        }
        let program = if cfg!(windows) { "Invoice.PDF.exe" } else if cfg!(target_os = "macos") { "setup.command" } else { "app.desktop" };
        assert!(runs_when_opened(&file(program)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = file("run");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(runs_when_opened(&script), "executable, whatever its name");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sizes_a_server_overstates_dont_overflow_the_progress() {
        assert_eq!(combined_progress([(u64::MAX, u64::MAX), (0, u64::MAX)].into_iter()), Some(0.5));
    }

    use super::*;

    #[cfg(windows)]
    #[test]
    fn opened_files_get_a_mark_of_the_web() {
        let dir = std::env::temp_dir().join(format!("komando-motw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tool.exe");
        std::fs::write(&file, b"MZ").unwrap();
        mark_from_internet(&file);
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let text = std::fs::read_to_string(&stream).expect("zone stream is readable");
        assert!(text.contains("[ZoneTransfer]") && text.contains("ZoneId=3"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn speed_shows_once_bytes_have_moved_for_a_second_and_smooths_out_bursts() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut rate = Rate::default();
        // Queued or listing: no bytes, no speed, and not stalled either.
        rate.sample(0, at(0));
        rate.sample(0, at(3000));
        assert_eq!(rate.speed(at(3000)), None);
        assert!(!rate.stalled(at(3000)));
        // 1 MB every 250 ms is 4 MB/s, shown only after a second of it.
        let mb = 1_000_000;
        for i in 0..=3 {
            rate.sample(mb * (i + 1), at(3000 + 250 * i));
        }
        assert_eq!(rate.speed(at(3750)), None);
        rate.sample(5 * mb, at(4000));
        let steady = rate.speed(at(4000)).unwrap();
        assert!((steady - 4e6).abs() < 1., "{steady}");
        // One burst of ten times as much moves it only part of the way there.
        rate.sample(15 * mb, at(4250));
        let after = rate.speed(at(4250)).unwrap();
        assert!(after > steady && after < 1e7, "{after}");
    }

    #[test]
    fn a_transfer_with_no_bytes_for_five_seconds_is_stalled() {
        let start = Instant::now();
        let mut rate = Rate::default();
        rate.sample(100, start);
        rate.sample(200, start + Duration::from_secs(1));
        assert!(!rate.stalled(start + Duration::from_secs(5)));
        rate.sample(200, start + Duration::from_secs(6));
        assert!(rate.stalled(start + Duration::from_secs(6)));
        assert_eq!(rate.speed(start + Duration::from_secs(6)), None);
        // Bytes again: going once more.
        rate.sample(300, start + Duration::from_secs(7));
        assert!(!rate.stalled(start + Duration::from_secs(7)));
    }

    #[test]
    fn restarting_a_download_resets_its_speed_sample() {
        let start = Instant::now();
        let mut rate = Rate::default();
        rate.sample(1024, start);
        rate.sample(2048, start + Duration::from_secs(1));
        assert_eq!(rate.speed(start + Duration::from_secs(1)), Some(1024.));
        rate.sample(0, start + Duration::from_secs(2));
        assert_eq!(rate.speed(start + Duration::from_secs(2)), None);
        assert!(!rate.stalled(start + Duration::from_secs(8)));
    }

    #[test]
    fn time_left_gets_rounder_the_further_off_it_is() {
        assert_eq!(time_left(5, 1.), "a few seconds left");
        assert_eq!(time_left(11, 1.), "15 s left");
        assert_eq!(time_left(55, 1.), "55 s left");
        assert_eq!(time_left(56, 1.), "about 1 min left");
        assert_eq!(time_left(60, 1.), "about 1 min left");
        assert_eq!(time_left(61, 1.), "about 2 min left");
        assert_eq!(time_left(3540, 1.), "about 59 min left");
        assert_eq!(time_left(3541, 1.), "about 1 h left");
        assert_eq!(time_left(3600, 1.), "about 1 h left");
        assert_eq!(time_left(4800, 1.), "about 1 h 20 min left");
    }

    #[test]
    fn transfers_of_unknown_size_are_left_out_until_known() {
        assert_eq!(combined_progress([(0, 0), (50, 200)].into_iter()), Some(0.25));
        assert_eq!(combined_progress([(0, 0)].into_iter()), None);
        assert_eq!(combined_progress(std::iter::empty()), None);
    }

    #[test]
    fn the_ring_repaints_only_when_its_percent_changes() {
        assert!(Activity::Progress(0.501).looks_like(Activity::Progress(0.504)));
        assert!(!Activity::Progress(0.50).looks_like(Activity::Progress(0.51)));
        assert!(Activity::Unknown.looks_like(Activity::Unknown));
        assert!(!Activity::Unknown.looks_like(Activity::Progress(0.)));
        assert!(!Activity::Idle.looks_like(Activity::Unknown));
    }

    #[test]
    fn progress_never_passes_complete() {
        // A file that grew on the server while it downloaded.
        assert_eq!(combined_progress([(150, 100)].into_iter()), Some(1.0));
    }
}
