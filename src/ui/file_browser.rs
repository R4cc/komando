//! The file browser: a panel beside an SSH Session's terminal, browsing that Host over SFTP on
//! the Session's own connection, or an FTP Session's server (ADR 0023). Both go through
//! `sftp::Remote`, so the code here says SFTP for either.
//!
//! Each Session has its own browser, which keeps its folder, history and selection while it is
//! closed. Transfers go to the shared [`Transfers`] list (the sidebar's Transfers entry).
//!
//! A folder listed before shows its last listing at once while it is listed again, and over SFTP
//! the first subfolders of the folder shown are listed ahead (see [`sftp::listings`] and
//! docs/adr/0027-folder-listings-are-kept-and-fetched-ahead.md).

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EntityId, EventEmitter, ExternalPaths, FocusHandle, Focusable, FontWeight, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, WeakEntity,
    Window, div, prelude::*, px, uniform_list,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;

use crate::favorites::Favorites;
use crate::session::InputSink;
use crate::sftp::{self, Access, Allowed, Entry, ErrorKind, Identity, Kind, Listing, OpError, Remote, format_size};
use crate::theme::{AppPalette, Appearance};
use crate::ui::popup::{self, Popup};
use crate::ui::transfers::{self, CopiedFrom, Job, ServerOp, Transfers};
use crate::ui::widgets::{Busy, BusyPhase, ButtonKind, busy_done, after_delay, button, focus_outline, icon_el, plural, spinner, status_dot};
use crate::ui::widgets::{IconButtonSize, disabled_color, icon_button_sized, stable_label};

/// How many subfolders of the folder shown are listed ahead, in the order they are shown.
const PREFETCH: usize = 20;
/// How many of those are listed at once. The server answers the requests on a channel in turn,
/// so one the user makes waits behind at most this many; each is canceled before its next
/// request when the user goes elsewhere.
const PREFETCH_AT_ONCE: usize = 2;

const ROW_HEIGHT: f32 = 30.;

/// Favorites, shared by every browser and saved on each change.
pub struct FavoriteStore {
    pub data: Favorites,
    dir: PathBuf,
    /// The favorites file when it could be neither read nor kept aside at start: it is the
    /// only copy of the user's favorites, so nothing is saved over it this run.
    in_place: Option<crate::model::Held>,
}

impl FavoriteStore {
    /// `in_place` is [`crate::model::Unreadable::in_place`] from loading `data`.
    pub fn new(dir: PathBuf, data: Favorites, in_place: Option<crate::model::Held>) -> Self {
        Self { data, dir, in_place }
    }

    /// Change the favorites and save them. An error says why they weren't saved: the change then
    /// lasts only until Komando quits.
    pub fn change(&mut self, f: impl FnOnce(&mut Favorites), cx: &mut Context<Self>) -> Result<(), String> {
        f(&mut self.data);
        cx.notify();
        self.save()
    }

    fn save(&self) -> Result<(), String> {
        if let Some(held) = &self.in_place {
            log::warn!("not saving favorites over {}, which {}", held.path.display(), held.why());
            return Err(format!("Favorites aren't saved: {} {}. {}.", held.path.display(), held.why(), held.remedy()));
        }
        self.data.save(&self.dir).map_err(|err| {
            log::error!("saving favorites: {err:#}");
            format!("Couldn't save favorites: {err:#}")
        })
    }
}

pub enum BrowserEvent {
    /// "Show hidden files" changed; remembered for new browsers.
    ShowHidden(bool),
    /// Try starting SFTP again (it failed).
    Retry,
    /// A download needs a live connection for its next attempt.
    ReconnectForTransfer,
    /// "Terminal here": take the Host's terminal to this folder.
    JumpTo(String),
    /// Browsing started on the Host's terminal's connection, before the Session's own is up:
    /// the browser shows in place of the connection log from now on.
    Borrowing,
}

/// Context-menu entries the user can switch on in Settings (all off by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuExtras {
    pub rename: bool,
    pub copy_to: bool,
    pub move_to: bool,
}

enum Conn {
    /// The Session isn't connected yet (or any more).
    Waiting(String),
    Connecting,
    Ready(Arc<Remote>),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Modified,
    Perms,
}

enum History {
    Push,
    /// Go to this position in the history (back and forward).
    To(usize),
    /// Reload in place.
    Stay,
}

struct Notice {
    text: SharedString,
    error: bool,
    seq: u64,
}

enum EditKind {
    Rename { path: String },
    NewFolder,
}

struct Edit {
    kind: EditKind,
    input: Entity<InputState>,
    _subscription: Subscription,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyOp {
    Copy,
    Move,
}

impl From<CopyOp> for ServerOp {
    fn from(op: CopyOp) -> Self {
        match op {
            CopyOp::Copy => ServerOp::Copy,
            CopyOp::Move => ServerOp::Move,
        }
    }
}

enum Dialog {
    CopyMove { op: CopyOp, paths: Vec<String>, input: Entity<InputState>, _subscription: Subscription },
    /// `folders`: some of them are folders.
    Delete { paths: Arc<[String]>, folders: bool },
    /// Uploads whose names already exist in the folder.
    Conflict { uploads: Vec<PathBuf>, dir: String, existing: Vec<String> },
    /// A copy or move into `dest`, where the names `existing` are taken.
    CopyConflict { op: CopyOp, pairs: Vec<(String, String)>, dest: String, existing: Vec<String> },
    /// A copy from another server whose names `existing` are taken in its folder.
    CopyFromConflict { copy: CopyFromServer, existing: Vec<String> },
}

/// Rows dragged here from another browser (the other side of a Split View), to copy from its
/// server into `dest` on this one.
#[derive(Clone)]
struct CopyFromServer {
    from: CopiedFrom,
    /// Each path there, and whether it is a folder.
    items: Vec<(String, bool)>,
    dest: String,
}

/// Rows being dragged: inside their browser, to move them into a folder; to another browser,
/// to copy them to its server.
#[derive(Clone)]
pub struct DraggedFiles {
    /// The browser they were dragged from.
    source: EntityId,
    browser: WeakEntity<FileBrowser>,
    paths: Arc<[String]>,
    label: SharedString,
}

impl DraggedFiles {
    /// The paths to move, if they were dragged inside `browser`. In a split view another
    /// Session's browser is on screen too: its paths are on another Host (or another
    /// connection), so dropped here they would move whatever has the same path on this one.
    fn paths_for(&self, browser: EntityId) -> Option<&[String]> {
        (self.source == browser).then_some(self.paths.as_ref())
    }
}

struct DragGhost {
    label: SharedString,
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.global::<Appearance>().app;
        div()
            .px(px(10.))
            .py(px(5.))
            .rounded(p.corner(7.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .text_size(px(12.))
            .text_color(p.text)
            .child(self.label.clone())
    }
}

pub struct FileBrowser {
    host_id: String,
    host_label: SharedString,
    /// "user@address:port": as the Library had it when the browser opened, then as each
    /// connection signed in.
    target: SharedString,
    /// Where the last connection signed in.
    signed_in_at: Option<sftp::Endpoint>,
    /// `conn` is an SFTP channel on the Host's terminal's connection, browsed while the Files
    /// Session's own connection signs in; that one replaces it once it is up (`connect`).
    borrowed: bool,
    favorites: Entity<FavoriteStore>,
    transfers: Entity<Transfers>,
    conn: Conn,
    cwd: Option<String>,
    history: Vec<String>,
    history_ix: usize,
    /// Shared with the listing cache so cached and fresh listings swap in without cloning entries.
    listing: Option<Arc<Listing>>,
    /// What the user may do in the current folder (create, rename, delete need write).
    dir_access: Access,
    /// `entries` indices in display order (sorted, hidden files filtered).
    rows: Vec<usize>,
    loading: bool,
    load_seq: u64,
    /// The folder couldn't be listed; shown in place of the list.
    load_error: Option<OpError>,
    notice: Option<Notice>,
    notice_seq: u64,
    /// The notice (its `seq`) saying that a folder couldn't be opened: opening one that can
    /// takes it away.
    open_failed: Option<u64>,
    /// A running operation, shown in the footer.
    busy: Option<SharedString>,
    /// Starting SFTP, loading a folder or running an operation: the footer's spinner, then
    /// its check. The workspace copies it for the title bar's SFTP button.
    indicator: Busy,
    /// What the footer says while `indicator` works.
    indicator_label: SharedString,
    selected: HashSet<String>,
    selection_cache: SelectionCache,
    anchor: Option<String>,
    /// The row Shift+arrows last moved to, when it isn't `anchor`: the selection runs from the
    /// anchor to it, so moving back shrinks it.
    cursor: Option<String>,
    sort: (SortKey, bool),
    show_hidden: bool,
    path_input: Entity<InputState>,
    editing_path: bool,
    /// Something changed on the server while a listing was loading, which may predate it.
    refresh_after_load: bool,
    /// As `refresh_after_load`, but a transfer changed it: there may be hundreds more to come (see
    /// `refresh_soon`).
    changed_by_transfer: bool,
    /// When the last listing arrived, and how long it took.
    listed: Option<(Instant, Duration)>,
    /// Lists the folder again in a while, for what transfers changed.
    refresh_due: Option<gpui::Task<()>>,
    edit: Option<Edit>,
    favorites_open: bool,
    /// The favorites list's own focus: it takes the keyboard when the list opens, so Tab
    /// goes on into its rows rather than past the rest of the browser first.
    favorites_focus: FocusHandle,
    /// When a click outside last closed the favorites list, so the click that closed it
    /// doesn't open it again when it lands on the star.
    favorites_closed_at: Option<std::time::Instant>,
    favorite_rename: Option<(String, Entity<InputState>, Subscription)>,
    dialog: Option<Dialog>,
    popup: Popup,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// The panel's width, set by the workspace; narrow panels drop columns.
    pub width: f32,
    /// The path to select once the next listing arrives.
    select_after_load: Option<String>,
    /// Optional context-menu entries, set by the workspace from Settings.
    pub menu_extras: MenuExtras,
    /// The Host has a terminal, for the menu's "Terminal here" to take there.
    pub terminal: bool,
    /// How it reaches the files, as its messages name it: "SFTP", or "FTPS" or "FTP" for an
    /// FTP Session (ADR 0023).
    pub protocol: &'static str,
    /// Goes up with every `connect` and `disconnected`, so the answer of a connection that was
    /// since replaced is ignored.
    connect_seq: u64,
    /// The folders listed so far on this Session's server.
    listings: sftp::listings::Listings,
    /// Subfolders being listed ahead, until the user goes elsewhere.
    prefetch: Option<Prefetch>,
    _subscriptions: Vec<Subscription>,
    /// What is bound to the window it is shown in (see `bind`).
    _window_subscriptions: Vec<Subscription>,
}

/// Cached summary and drag payload for the current selection, invalidated whenever `selected`
/// or `rows` changes. Keeps per-frame rendering and scrolling `O(1)` even with tens of thousands
/// of selected rows.
#[derive(Default)]
struct SelectionCache {
    summary: Option<SelectionSummary>,
    dragged: Option<Arc<[String]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SelectionSummary {
    bytes: u64,
    can_download: bool,
}

impl SelectionCache {
    fn invalidate(&mut self) {
        self.summary = None;
        self.dragged = None;
    }

    fn summary(&mut self, entries: &[Entry], rows: &[usize], selected: &HashSet<String>) -> SelectionSummary {
        *self.summary.get_or_insert_with(|| {
            if selected.is_empty() {
                return SelectionSummary { bytes: 0, can_download: false };
            }
            let (mut bytes, mut can_download) = (0u64, false);
            for &i in rows {
                let entry = &entries[i];
                if selected.contains(&entry.path) {
                    if !entry.is_dir() && let Some(size) = entry.size {
                        bytes = bytes.saturating_add(size);
                    }
                    if !entry.locked() && entry.kind != Kind::Other {
                        can_download = true;
                    }
                }
            }
            SelectionSummary { bytes, can_download }
        })
    }

    fn dragged(&mut self, entries: &[Entry], rows: &[usize], selected: &HashSet<String>) -> Arc<[String]> {
        Arc::clone(self.dragged.get_or_insert_with(|| {
            rows.iter()
                .map(|&i| &entries[i])
                .filter(|e| selected.contains(&e.path))
                .map(|e| e.path.clone())
                .collect::<Vec<_>>()
                .into()
        }))
    }
}

/// Listing the subfolders of the folder shown ahead of the user opening them.
struct Prefetch {
    /// The listing on the SSH runtime: aborted between two requests when the user goes on.
    job: tokio::task::AbortHandle,
    /// Puts each listing in `listings` as it arrives.
    _keep: gpui::Task<()>,
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.job.abort();
    }
}

impl EventEmitter<BrowserEvent> for FileBrowser {}

impl Focusable for FileBrowser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileBrowser {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host_id: String,
        host_label: SharedString,
        target: SharedString,
        favorites: Entity<FavoriteStore>,
        transfers: Entity<Transfers>,
        show_hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path_input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to folder…"));
        let subscriptions = vec![cx.observe(&favorites, |_, _, cx| cx.notify())];
        let mut this = Self {
            host_id,
            host_label,
            target,
            signed_in_at: None,
            borrowed: false,
            favorites,
            transfers,
            conn: Conn::Waiting("Waiting for the session to connect…".into()),
            cwd: None,
            history: vec![],
            history_ix: 0,
            listing: None,
            dir_access: Access::UNKNOWN,
            rows: vec![],
            loading: false,
            load_seq: 0,
            load_error: None,
            notice: None,
            notice_seq: 0,
            open_failed: None,
            busy: None,
            indicator: Busy::default(),
            indicator_label: SharedString::default(),
            selected: HashSet::new(),
            selection_cache: SelectionCache::default(),
            anchor: None,
            cursor: None,
            sort: (SortKey::Name, true),
            show_hidden,
            path_input,
            editing_path: false,
            refresh_after_load: false,
            changed_by_transfer: false,
            listed: None,
            refresh_due: None,
            edit: None,
            favorites_open: false,
            favorites_focus: cx.focus_handle(),
            favorites_closed_at: None,
            favorite_rename: None,
            dialog: None,
            popup: Popup::default(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            width: 520.,
            select_after_load: None,
            menu_extras: MenuExtras::default(),
            terminal: false,
            protocol: "SFTP",
            connect_seq: 0,
            listings: Default::default(),
            prefetch: None,
            _subscriptions: subscriptions,
            _window_subscriptions: vec![],
        };
        this.bind(window, cx);
        this
    }

    /// Show the browser in `window` from now on: when it is created, and when its Session
    /// moves to another Komando window.
    pub fn bind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = cx.subscribe_in(&self.path_input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().trim().to_string();
                this.editing_path = false;
                if !text.is_empty() {
                    let path = this.expand(&text);
                    this.navigate(path, cx);
                }
                window.focus(&this.focus, cx);
                cx.notify();
            }
            InputEvent::Blur => {
                this.editing_path = false;
                cx.notify();
            }
            _ => {}
        });
        self._window_subscriptions = vec![path];
    }

    // ---- connection ---------------------------------------------------------------

    pub fn remote(&self) -> Option<Arc<Remote>> {
        match &self.conn {
            Conn::Ready(remote) => Some(remote.clone()),
            _ => None,
        }
    }

    pub fn is_connecting(&self) -> bool {
        matches!(self.conn, Conn::Connecting)
    }

    pub fn reconnecting_for_transfer(&mut self, cx: &mut Context<Self>) {
        self.connect_seq += 1;
        self.conn = Conn::Connecting;
        self.sync_indicator(true, cx);
        cx.notify();
    }

    /// Connected or on its way: nothing to do when the Session (re)connects.
    pub fn is_connected(&self) -> bool {
        matches!(self.conn, Conn::Ready(_) | Conn::Connecting)
    }

    /// Starting SFTP, or loading a folder (the first one included).
    fn is_busy(&self) -> bool {
        match self.conn {
            Conn::Connecting => true,
            Conn::Ready(_) => self.loading || (self.cwd.is_none() && self.load_error.is_none()),
            Conn::Waiting(_) | Conn::Failed(_) => false,
        }
    }

    /// The work under way and its indicator (see `indicator`).
    pub fn indicator(&self) -> Busy {
        self.indicator
    }

    /// Keep `indicator` in step after work starts or ends. `ok`: the work that just ended
    /// succeeded, so a check follows once nothing else is under way.
    fn sync_indicator(&mut self, ok: bool, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.is_busy() {
            self.indicator_label = self.busy.clone().unwrap_or_else(|| {
                if matches!(self.conn, Conn::Connecting) { format!("Starting {}…", self.protocol) } else { "Loading…".to_string() }.into()
            });
            self.indicator.start();
            if !ok {
                self.indicator.fail();
            }
        } else {
            self.indicator.finish(ok, cx);
        }
    }

    /// Browsing on the Host's terminal's connection while the Session's own signs in.
    pub fn is_borrowing(&self) -> bool {
        self.borrowed && matches!(self.conn, Conn::Ready(_))
    }

    /// Browse on an SFTP channel the Host's connected terminal opened (`answer`) until the
    /// Session's own connection is up, so the files show without waiting for a second sign-in
    /// (docs/adr/0028-files-start-on-the-terminals-connection.md). `route` is where the Session's
    /// own connection signs in (see `sftp::Endpoint::route`): a terminal signed in anywhere else,
    /// as another user say, is not used. Nothing changes if the channel can't be opened, or the
    /// Session's own connection was quicker.
    pub fn borrow(&mut self, answer: futures::channel::oneshot::Receiver<anyhow::Result<Remote>>, route: String, cx: &mut Context<Self>) {
        if self.is_connected() {
            return;
        }
        self.connect_seq += 1;
        let seq = self.connect_seq;
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.connect_seq != seq || this.is_connected() {
                    return;
                }
                match result {
                    Ok(Ok(remote)) if remote.endpoint.route == route => {
                        this.use_remote(remote, cx);
                        this.borrowed = true;
                        cx.emit(BrowserEvent::Borrowing);
                    }
                    Ok(Ok(remote)) => log::info!("not browsing on the terminal's connection: it leads to {}", remote.endpoint.route),
                    Ok(Err(err)) => log::info!("not browsing on the terminal's connection: {err:#}"),
                    Err(_) => {}
                }
            });
        })
        .detach();
    }

    /// Browse on `remote` from now on, in the folder shown or the home folder. Taken for the
    /// Session's own connection; `borrow` marks it as the terminal's afterwards.
    fn use_remote(&mut self, remote: Remote, cx: &mut Context<Self>) {
        self.borrowed = false;
        // Signed in somewhere else (the Host was edited): the folder and its history were the
        // other server's.
        if self.signed_in_at.as_ref().is_some_and(|at| *at != remote.endpoint) {
            self.forget_folder();
        }
        self.signed_in_at = Some(remote.endpoint.clone());
        if !remote.endpoint.at.is_empty() {
            self.target = remote.endpoint.at.clone().into();
        }
        let start = self.cwd.clone().unwrap_or_else(|| remote.home.clone());
        self.conn = Conn::Ready(Arc::new(remote));
        self.load(start, History::Stay, cx);
    }

    /// Open SFTP on the Session's connection. Browsing on the terminal's connection (`borrow`)
    /// goes on until the Session's own SFTP is up, and then carries on there in the same folder.
    pub fn connect(&mut self, sink: Option<InputSink>, cx: &mut Context<Self>) {
        let handover = self.is_borrowing();
        // A question asked about the connection before (replace, delete) mustn't be answered
        // on this one. One asked while borrowing is about the same server's files.
        if !handover {
            self.dialog = None;
        }
        self.connect_seq += 1;
        let seq = self.connect_seq;
        let Some(answer) = sink.and_then(|s| s.open_sftp()) else {
            if handover {
                return;
            }
            self.conn = Conn::Waiting("The session isn't connected. Reconnect it to browse files.".into());
            self.indicator.clear();
            cx.notify();
            return;
        };
        if !handover {
            self.conn = Conn::Connecting;
            self.sync_indicator(true, cx);
        }
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.connect_seq != seq {
                    return;
                }
                if handover {
                    match result {
                        Ok(Ok(remote)) => this.use_remote(remote, cx),
                        // The terminal's channel still works: browse on there rather than fail.
                        Ok(Err(err)) => log::warn!("SFTP on the session's own connection: {err:#}"),
                        Err(_) => {}
                    }
                    cx.notify();
                    return;
                }
                let ok = matches!(result, Ok(Ok(_)));
                match result {
                    Ok(Ok(remote)) => this.use_remote(remote, cx),
                    Ok(Err(err)) => this.conn = Conn::Failed(format!("{err:#}")),
                    Err(_) => this.conn = Conn::Waiting("The session ended. Reconnect it to browse files.".into()),
                }
                this.sync_indicator(ok, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Forget the folder shown, the way there, and every folder listed.
    fn forget_folder(&mut self) {
        self.listings.clear();
        self.prefetch = None;
        self.cwd = None;
        self.history.clear();
        self.history_ix = 0;
        self.listing = None;
        self.rows.clear();
        self.selected.clear();
        self.selection_cache.invalidate();
        self.anchor = None;
        self.cursor = None;
        self.select_after_load = None;
    }

    fn entries(&self) -> &[Entry] {
        self.listing.as_deref().map_or(&[], |l| l.entries.as_slice())
    }

    /// Trim background folder caches, cancel speculative prefetching, and drop extra idle FTP
    /// control connections while this File Browser is not displayed in any window.
    pub fn release_hidden(&mut self) -> bool {
        let mut freed = self.prefetch.take().is_some();
        freed |= self.listings.trim(16, 5_000, self.cwd.as_deref());
        if let Some(remote) = self.remote() {
            freed |= remote.trim_idle();
        }
        freed
    }

    /// The Session's connection ended.
    pub fn disconnected(&mut self, cx: &mut Context<Self>) {
        // Its question (replace, delete) was about this connection's files.
        self.dialog = None;
        self.connect_seq += 1;
        self.conn = Conn::Waiting("The session is disconnected. Reconnect it to browse files.".into());
        self.borrowed = false;
        self.prefetch = None;
        self.listings.trim(1, 5_000, self.cwd.as_deref());
        self.loading = false;
        self.busy = None;
        self.indicator.clear();
        cx.notify();
    }

    // ---- navigation ---------------------------------------------------------------

    fn identity(&self) -> Identity {
        self.remote().map(|r| r.identity.clone()).unwrap_or_default()
    }

    /// `~` and relative paths are taken from the home folder and the current folder. The
    /// result has no `.` or trailing slash, so it compares equal to the folder it names.
    /// Leave `..` for the server: a preceding component might be a symlink.
    fn expand(&self, text: &str) -> String {
        let home = self.remote().map(|r| r.home.clone()).unwrap_or_else(|| "/".into());
        let path = if text == "~" {
            home
        } else if let Some(rest) = text.strip_prefix("~/") {
            sftp::join(&home, rest)
        } else if text.starts_with('/') {
            text.to_string()
        } else {
            sftp::join(self.cwd.as_deref().unwrap_or(&home), text)
        };
        clean_path(&path)
    }

    pub fn navigate(&mut self, path: String, cx: &mut Context<Self>) {
        self.load(path, History::Push, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(cwd) = self.cwd.clone() {
            self.load(cwd, History::Stay, cx);
        } else if let Some(remote) = self.remote() {
            self.load(remote.home.clone(), History::Stay, cx);
        }
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history_ix > 0 {
            let ix = self.history_ix - 1;
            self.load(self.history[ix].clone(), History::To(ix), cx);
        }
    }

    fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.history_ix + 1 < self.history.len() {
            let ix = self.history_ix + 1;
            self.load(self.history[ix].clone(), History::To(ix), cx);
        }
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        if let Some(cwd) = self.cwd.clone()
            && let Some(parent) = sftp::parent(&cwd)
        {
            self.select_after_load = Some(cwd);
            self.navigate(parent, cx);
        }
    }

    /// Something changed in `dir` on the server (an upload finished): show it.
    pub fn changed_on_server(&mut self, dir: &str, cx: &mut Context<Self>) {
        self.listings.changed_in(dir);
        if self.loading {
            // The listing on its way may have been read before the change: list again after.
            self.changed_by_transfer = true;
        } else if self.cwd.as_deref() == Some(dir) {
            self.refresh_soon(cx);
        }
    }

    /// List the folder shown again, now or a little after the last time. With hundreds of files
    /// uploading into it, it would otherwise be listed without a break until the last one is there.
    fn refresh_soon(&mut self, cx: &mut Context<Self>) {
        if self.refresh_due.is_some() {
            return;
        }
        let wait = self.listed.map_or(Duration::ZERO, |(at, took)| wait_to_list(at.elapsed(), took));
        if wait.is_zero() {
            self.refresh(cx);
            return;
        }
        self.refresh_due = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.refresh_due = None;
                // One on its way since, or another folder, was asked for after the change.
                if !this.loading {
                    this.refresh(cx);
                }
            });
        }));
    }

    /// Go to the folder holding `path` and select it.
    pub fn reveal(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(parent) = sftp::parent(path) {
            self.select_after_load = Some(path.to_string());
            self.navigate(parent, cx);
        }
    }

    fn load(&mut self, path: String, history: History, cx: &mut Context<Self>) {
        let Some(remote) = self.remote() else { return };
        // What is listed ahead would only queue in front of this.
        self.prefetch = None;
        self.load_seq += 1;
        let seq = self.load_seq;
        let connection = self.connect_seq;
        // Another folder listed before shows at once, as it was then; this listing replaces it.
        let mut history = history;
        if !matches!(history, History::Stay)
            && let Some(kept) = self.listings.get(&path)
            && self.cwd.as_deref() != Some(kept.path.as_str())
        {
            self.loaded(Ok(kept), history, true, cx);
            history = History::Stay;
        }
        self.loading = true;
        self.sync_indicator(true, cx);
        // This one shows what changed until now.
        self.refresh_due = None;
        let started = Instant::now();
        let asked = path.clone();
        let task = sftp::spawn(async move { remote.list(&path).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r).map(Arc::new);
            let _ = this.update(cx, |this, cx| {
                // Kept even when the user has gone on meanwhile, unless the connection changed.
                if let Ok(listing) = &result
                    && this.connect_seq == connection
                {
                    this.listings.put(&asked, Arc::clone(listing));
                }
                if seq == this.load_seq {
                    this.listed = Some((Instant::now(), started.elapsed()));
                    this.loaded(result, history, false, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Show a listing, or why there is none. `kept`: it is the folder's last listing, shown
    /// while the server's own is on its way.
    fn loaded(&mut self, result: Result<Arc<Listing>, OpError>, history: History, kept: bool, cx: &mut Context<Self>) {
        self.loading = false;
        let ok = result.is_ok();
        match result {
            Ok(listing) => {
                if !matches!(history, History::Stay)
                    && let Some(seq) = self.open_failed.take()
                    && self.notice.as_ref().is_some_and(|n| n.seq == seq)
                {
                    self.notice = None;
                }
                let same_folder = self.cwd.as_deref() == Some(listing.path.as_str());
                match history {
                    History::Push if !same_folder => {
                        self.history.truncate(self.history_ix + 1);
                        self.history.push(listing.path.clone());
                        self.history_ix = self.history.len() - 1;
                    }
                    History::To(ix) => self.history_ix = ix,
                    _ if self.history.is_empty() => {
                        self.history.push(listing.path.clone());
                        self.history_ix = 0;
                    }
                    _ => {}
                }
                if !same_folder {
                    self.selected.clear();
                    self.selection_cache.invalidate();
                    self.anchor = None;
                    self.cursor = None;
                    self.edit = None;
                    // The path bar shows where the browser is now, not a path typed earlier.
                    self.editing_path = false;
                    self.scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
                self.cwd = Some(listing.path.clone());
                self.dir_access = listing.access;
                self.listing = Some(listing);
                self.load_error = None;
                self.update_rows();
                let entries = self.listing.as_deref().map_or(&[][..], |l| l.entries.as_slice());
                if restore_selection(entries, &self.rows, &mut self.selected, self.select_after_load.as_deref()) {
                    self.anchor = self.select_after_load.take();
                    self.cursor = None;
                } else if !kept {
                    // A cached listing may predate the file. Give the fresh listing a chance.
                    self.select_after_load = None;
                }
                self.selection_cache.invalidate();
                self.scroll_to_selection();
                if !kept {
                    let by_transfer = std::mem::take(&mut self.changed_by_transfer);
                    if std::mem::take(&mut self.refresh_after_load) {
                        self.refresh(cx);
                    } else if by_transfer {
                        self.refresh_soon(cx);
                    } else {
                        self.prefetch_subfolders(cx);
                    }
                }
            }
            Err(err) => {
                self.refresh_after_load = false;
                self.changed_by_transfer = false;
                self.select_after_load = None;
                match (&self.cwd, history) {
                    // Reloading the folder on screen failed: it's gone or no longer readable.
                    (Some(_), History::Stay) | (None, _) => {
                        self.load_error = Some(err);
                        self.listing = None;
                        self.selected.clear();
                        self.selection_cache.invalidate();
                        self.anchor = None;
                        self.cursor = None;
                        self.update_rows();
                    }
                    // Going somewhere else failed: stay here and say why.
                    _ => {
                        let message = match err.kind {
                            ErrorKind::PermissionDenied => format!("Couldn't open that folder. {}", err.message),
                            ErrorKind::NotFound => format!("That folder doesn't exist on {}. {}", self.host_label, err.message),
                            _ => format!("Couldn't open that folder: {}", err.message),
                        };
                        self.notify_error(message, cx);
                        self.open_failed = Some(self.notice_seq);
                    }
                }
            }
        }
        self.sync_indicator(ok, cx);
        cx.notify();
    }

    /// List the first subfolders of the folder shown ahead, so opening one shows it at once.
    /// Only over SFTP, where a listing is a few requests on the open channel, and not while a
    /// transfer runs, whose data it would hold up.
    fn prefetch_subfolders(&mut self, cx: &mut Context<Self>) {
        self.prefetch = None;
        let Some(remote) = self.remote().filter(|remote| remote.lists_cheaply()) else { return };
        if self.transfers.read(cx).has_active() {
            return;
        }
        let entries = self.entries();
        let folders: Vec<String> = self
            .rows
            .iter()
            .map(|&i| &entries[i])
            .filter(|entry| entry.is_dir() && !entry.locked() && !self.listings.contains(&entry.path))
            .take(PREFETCH)
            .map(|entry| entry.path.clone())
            .collect();
        if folders.is_empty() {
            return;
        }
        let (found, mut arrived) = futures::channel::mpsc::unbounded();
        let job = crate::session::ssh::runtime().spawn(async move {
            use futures::StreamExt as _;
            let listed = futures::stream::iter(folders).map(|path| {
                let remote = remote.clone();
                async move {
                    let listing = remote.list(&path).await;
                    (path, listing)
                }
            });
            let mut listed = std::pin::pin!(listed.buffer_unordered(PREFETCH_AT_ONCE));
            while let Some((path, listing)) = listed.next().await {
                // One that can't be listed is left for when the user opens it, to say why.
                if let Ok(listing) = listing
                    && found.unbounded_send((path, listing)).is_err()
                {
                    return;
                }
            }
        });
        let connection = self.connect_seq;
        let keep = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((path, listing)) = arrived.next().await {
                let kept = this.update(cx, |this, _| {
                    if this.connect_seq == connection {
                        this.listings.put(&path, listing);
                    }
                });
                if kept.is_err() {
                    return;
                }
            }
        });
        self.prefetch = Some(Prefetch { job: job.abort_handle(), _keep: keep });
    }

    /// Komando is about to change the items at `paths` on the server (create, rename, move,
    /// delete, upload over them): the listings that would show them as they were are forgotten,
    /// and what is being listed ahead stops, as it may read them mid-change.
    fn changing(&mut self, paths: &[&str]) {
        self.prefetch = None;
        for path in paths {
            self.listings.changed(path);
        }
    }

    // ---- rows and selection ---------------------------------------------------------

    fn update_rows(&mut self) {
        let entries = self.entries();
        self.rows = sort_rows(entries, self.show_hidden, self.sort);
        self.selection_cache.invalidate();
    }

    fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.sort = if self.sort.0 == key { (key, !self.sort.1) } else { (key, key == SortKey::Name) };
        self.update_rows();
        cx.notify();
    }

    pub fn set_show_hidden(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_hidden = show;
        self.update_rows();
        if !show && !self.selected.is_empty() {
            let entries = self.listing.as_deref().map_or(&[][..], |l| l.entries.as_slice());
            restore_selection(entries, &self.rows, &mut self.selected, None);
            self.selection_cache.invalidate();
        }
        cx.emit(BrowserEvent::ShowHidden(show));
        cx.notify();
    }

    fn selection_summary(&mut self) -> SelectionSummary {
        let entries = self.listing.as_deref().map_or(&[][..], |l| l.entries.as_slice());
        self.selection_cache.summary(entries, &self.rows, &self.selected)
    }

    fn selection_dragged(&mut self) -> Arc<[String]> {
        let entries = self.listing.as_deref().map_or(&[][..], |l| l.entries.as_slice());
        self.selection_cache.dragged(entries, &self.rows, &self.selected)
    }

    fn has_parent(&self) -> bool {
        self.cwd.as_deref().is_some_and(|c| c != "/")
    }

    fn entry(&self, path: &str) -> Option<&Entry> {
        self.entries().iter().find(|e| e.path == path)
    }

    /// Selected entries in display order, borrowed without cloning.
    fn selected_entries(&self) -> impl Iterator<Item = &Entry> + '_ {
        let entries = self.entries();
        self.rows.iter().map(move |&i| &entries[i]).filter(|e| self.selected.contains(&e.path))
    }

    /// Selected entries, in display order.
    fn selection(&self) -> Vec<Entry> {
        self.selected_entries().cloned().collect()
    }

    fn visible_index(&self, path: &str) -> Option<usize> {
        let entries = self.entries();
        self.rows.iter().position(|&i| entries[i].path == path)
    }

    fn scroll_to_selection(&self) {
        if let Some(path) = self.cursor.as_ref().or(self.anchor.as_ref())
            && let Some(ix) = self.visible_index(path)
        {
            self.scroll.scroll_to_item(ix + self.has_parent() as usize, ScrollStrategy::Center);
        }
    }

    fn click_row(&mut self, path: String, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let mods = event.modifiers();
        if event.click_count() >= 2 && !mods.control && !mods.shift {
            if let Some(entry) = self.entry(&path).cloned() {
                self.open_entry(&entry, cx);
            }
            return;
        }
        if mods.shift
            && let Some(anchor) = self.anchor.clone()
            && let (Some(a), Some(b)) = (self.visible_index(&anchor), self.visible_index(&path))
        {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            if !mods.control {
                self.selected.clear();
            }
            for &i in &self.rows[lo..=hi] {
                self.selected.insert(self.entries()[i].path.clone());
            }
            self.cursor = Some(path);
        } else if mods.control || mods.platform {
            if !self.selected.remove(&path) {
                self.selected.insert(path.clone());
            }
            self.anchor = Some(path);
            self.cursor = None;
        } else {
            self.selected = HashSet::from([path.clone()]);
            self.anchor = Some(path);
            self.cursor = None;
        }
        self.selection_cache.invalidate();
        cx.notify();
    }

    /// Right-click: a row outside the selection becomes the selection.
    fn right_click_row(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.selected.contains(&path) {
            self.selected = HashSet::from([path.clone()]);
            self.selection_cache.invalidate();
            self.anchor = Some(path);
            self.cursor = None;
            cx.notify();
        }
    }

    /// Take the keyboard to the row `key` leads to: an arrow, Page Up or Down, Home or End.
    fn move_cursor(&mut self, key: &str, extend: bool, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let current = self.cursor.as_ref().or(self.anchor.as_ref()).and_then(|p| self.visible_index(p));
        // A row less than the list shows, so the last one read stays in view.
        let shown = self.scroll.0.borrow().last_item_size.map_or(0., |size| f32::from(size.item.height) / ROW_HEIGHT);
        let next = next_row(key, current, self.rows.len(), (shown as usize).saturating_sub(1).max(1));
        let path = self.entries()[self.rows[next]].path.clone();
        // Shift: the selection runs from the anchor to the new row, as with Shift+click.
        if extend && let Some(anchor) = self.anchor.as_deref().and_then(|p| self.visible_index(p)) {
            let (lo, hi) = if anchor <= next { (anchor, next) } else { (next, anchor) };
            let entries = self.entries();
            self.selected = self.rows[lo..=hi].iter().map(|&i| entries[i].path.clone()).collect();
            self.cursor = Some(path);
        } else {
            self.selected = HashSet::from([path.clone()]);
            self.anchor = Some(path);
            self.cursor = None;
        }
        self.selection_cache.invalidate();
        self.scroll_to_selection();
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let entries = self.entries();
        self.selected = self.rows.iter().map(|&i| entries[i].path.clone()).collect();
        self.selection_cache.invalidate();
        cx.notify();
    }

    // ---- notices ------------------------------------------------------------------

    fn notify_error(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        // Work that reported an error ends without a check, even if it partly succeeded.
        self.indicator.fail();
        self.show_notice(text.into(), true, cx);
    }

    fn notify_info(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_notice(text.into(), false, cx);
    }

    fn show_notice(&mut self, text: SharedString, error: bool, cx: &mut Context<Self>) {
        self.notice_seq += 1;
        let seq = self.notice_seq;
        self.notice = Some(Notice { text, error, seq });
        let secs = if error { 10 } else { 4 };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(secs)).await;
            let _ = this.update(cx, |this, cx| {
                if this.notice.as_ref().is_some_and(|n| n.seq == seq) {
                    this.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ---- operations ---------------------------------------------------------------

    /// Run an operation on the server, show it in the footer, then reload the folder.
    fn run_op<T: Send + 'static>(
        &mut self,
        busy: impl Into<SharedString>,
        op: impl FnOnce(Arc<Remote>) -> futures::future::BoxFuture<'static, Result<T, OpError>>,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<T, OpError>, &mut Context<Self>) + 'static,
    ) {
        let Some(remote) = self.remote() else {
            self.notify_error("Not connected.", cx);
            return;
        };
        self.busy = Some(busy.into());
        self.sync_indicator(true, cx);
        let task = sftp::spawn(op(remote));
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                let ok = result.is_ok();
                done(this, result, cx);
                // A folder on its way (the user went on meanwhile) isn't replaced by this one's.
                if this.loading {
                    this.refresh_after_load = true;
                } else {
                    this.refresh(cx);
                }
                this.sync_indicator(ok, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_entry(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        match entry.kind {
            Kind::Dir => self.navigate(entry.path.clone(), cx),
            _ => self.download(vec![entry.clone()], true, cx),
        }
    }

    fn open_selection(&mut self, cx: &mut Context<Self>) {
        let mut selection = self.selection();
        match selection.as_slice() {
            [entry] => self.open_entry(entry, cx),
            [] => {}
            _ => {
                selection.retain(|e| !e.is_dir());
                if selection.is_empty() {
                    self.notify_info("Enter downloads the selected files. Use Download for folders.", cx);
                    return;
                }
                self.download(selection, false, cx);
            }
        }
    }

    /// Download files and folders to the Downloads folder. `open_after` opens a single file
    /// with its default program once it has arrived.
    fn download(&mut self, entries: Vec<Entry>, open_after: bool, cx: &mut Context<Self>) {
        let Some(remote) = self.remote() else { return };
        let locked: Vec<&str> = entries.iter().filter(|e| e.locked()).map(|e| e.name.as_str()).collect();
        if !locked.is_empty() {
            self.notify_error(
                format!(
                    "You don't have permission to read {}. Nothing was downloaded for {}.",
                    list_names(&locked),
                    if locked.len() == 1 { "it" } else { "them" },
                ),
                cx,
            );
        }
        let source = cx.entity().downgrade();
        let host = self.host_label.clone();
        let dir = transfers::download_dir();
        // Sockets, pipes, devices and broken links have nothing to download.
        let special: Vec<&str> = entries.iter().filter(|e| !e.locked() && e.kind == Kind::Other).map(|e| e.name.as_str()).collect();
        if !special.is_empty() && locked.is_empty() {
            self.notify_error(not_transferable(&special, "downloaded"), cx);
        }
        let wanted: Vec<Entry> = entries.into_iter().filter(|e| !e.locked() && e.kind != Kind::Other).collect();
        if wanted.is_empty() {
            return;
        }
        self.transfers.update(cx, |t, cx| {
            if wanted.len() > 1 && !open_after {
                t.start_downloads(wanted, dir, host, source, remote, cx);
                return;
            }
            for entry in wanted {
                let job = Job::Download { remote_path: entry.path.clone(), dir: dir.clone(), open_after: open_after && !entry.is_dir() };
                t.start(job, entry.name.clone(), entry.is_dir(), host.clone(), source.clone(), remote.clone(), cx);
            }
        });
    }

    fn pick_uploads(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.cwd.clone() else { return };
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = this.update(cx, |this, cx| this.upload(paths, dir, cx));
        })
        .detach();
    }

    /// Upload into `dir`, asking first when names are taken there.
    fn upload(&mut self, paths: Vec<PathBuf>, dir: String, cx: &mut Context<Self>) {
        // A pipe, socket or device (followed through links, as uploads read them) has no end
        // to upload: opening a pipe would wait for a writer forever. One that can't be looked
        // at goes on, so its transfer reports why.
        let (paths, special): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|path| std::fs::metadata(path).map_or(true, |meta| meta.is_file() || meta.is_dir()));
        if !special.is_empty() {
            let names: Vec<String> = special.iter().map(|p| upload_name(p)).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            self.notify_error(not_transferable(&names, "uploaded"), cx);
        }
        if paths.is_empty() {
            return;
        }
        if self.cwd.as_deref() == Some(dir.as_str()) && self.dir_access.write == Allowed::No {
            self.notify_error(format!("You don't have permission to write to {dir}. Nothing was uploaded."), cx);
            return;
        }
        let Some(remote) = self.remote() else { return };
        let targets = paths.iter().map(|p| sftp::join(&dir, &upload_name(p))).collect();
        let task = taken_names(remote, targets);
        let seq = self.connect_seq;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                // Looked up on a connection that has since gone: nothing to ask or start.
                _ if this.connect_seq != seq => {}
                Ok(existing) if existing.is_empty() => this.start_uploads(paths, dir, false, None, cx),
                Ok(existing) => {
                    this.dialog = Some(Dialog::Conflict { uploads: paths, dir, existing });
                    cx.notify();
                }
                Err(err) => this.notify_error(explain(&format!("upload to {dir}"), &err), cx),
            });
        })
        .detach();
    }

    /// "Keep both" on the conflict dialog: upload under free names. `existing` are the names
    /// found taken in `dir`.
    fn keep_both(&mut self, paths: Vec<PathBuf>, dir: String, existing: Vec<String>, cx: &mut Context<Self>) {
        let taken = names_in(&dir, self.cwd.as_deref(), self.entries(), &existing);
        let list_dir = dir.clone();
        self.with_names_taken_in(list_dir, taken, move |this, taken, cx| this.start_uploads(paths, dir, false, Some(taken), cx), cx);
    }

    /// Call `go` with the names taken in `dir` for "Keep both": `taken`, plus what else is in
    /// `dir`. When `dir` isn't the folder on screen (the items were dropped on a folder row),
    /// it is listed first, so a "name (1)" is free too.
    fn with_names_taken_in(
        &mut self, dir: String, mut taken: HashSet<String>,
        go: impl FnOnce(&mut Self, HashSet<String>, &mut Context<Self>) + 'static, cx: &mut Context<Self>,
    ) {
        if self.cwd.as_deref() == Some(dir.as_str()) {
            go(self, taken, cx);
            return;
        }
        let Some(remote) = self.remote() else { return };
        let task = sftp::spawn(async move { remote.list(&dir).await });
        let seq = self.connect_seq;
        cx.spawn(async move |this, cx| {
            // Not listed: the names known to be taken still get free ones.
            if let Ok(Ok(listing)) = task.await {
                taken.extend(listing.entries.into_iter().map(|e| e.name));
            }
            // Listed on a connection that has since gone: nothing to start.
            let _ = this.update(cx, |this, cx| if this.connect_seq == seq { go(this, taken, cx) });
        })
        .detach();
    }

    /// `replace` replaces files of the same name; with `taken` (Keep both), a new one whose
    /// name is in it gets a free name instead.
    fn start_uploads(&mut self, paths: Vec<PathBuf>, dir: String, replace: bool, taken: Option<HashSet<String>>, cx: &mut Context<Self>) {
        let Some(remote) = self.remote() else { return };
        let source = cx.entity().downgrade();
        let host = self.host_label.clone();
        let names = upload_names(&paths, taken);
        let targets: Vec<String> = names.iter().map(|name| sftp::join(&dir, name)).collect();
        self.changing(&targets.iter().map(String::as_str).collect::<Vec<_>>());
        self.transfers.update(cx, |t, cx| {
            for (path, name) in paths.into_iter().zip(names) {
                let is_dir = path.is_dir();
                let job = Job::Upload { local: path, remote_dir: dir.clone(), name: name.clone(), replace };
                t.start(job, name, is_dir, host.clone(), source.clone(), remote.clone(), cx);
            }
        });
    }

    fn start_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cwd.is_none() {
            return;
        }
        if self.dir_access.write == Allowed::No {
            self.notify_error("You don't have permission to create folders here.", cx);
            return;
        }
        let taken: HashSet<String> = self.entries().iter().map(|e| e.name.clone()).collect();
        let name = sftp::unique_name("New folder", |n| taken.contains(n));
        self.begin_edit(EditKind::NewFolder, &name, window, cx);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn start_rename(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(&path) else { return };
        // F2 as the menu does: not where nothing can be renamed.
        if self.dir_access.write == Allowed::No {
            self.notify_error("You don't have permission to rename items here.", cx);
            return;
        }
        let name = entry.name.clone();
        self.selected = HashSet::from([path.clone()]);
        self.selection_cache.invalidate();
        self.anchor = Some(path.clone());
        self.cursor = None;
        self.begin_edit(EditKind::Rename { path }, &name, window, cx);
    }

    fn begin_edit(&mut self, kind: EditKind, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.commit_edit(cx);
                window.focus(&this.focus, cx);
            }
            InputEvent::Blur => this.commit_edit(cx),
            _ => {}
        });
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.edit = Some(Edit { kind, input, _subscription: subscription });
        cx.notify();
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.take() else { return };
        let Some(cwd) = self.cwd.clone() else { return };
        let typed = edit.input.read(cx).value().to_string();
        let name = typed.trim().to_string();
        cx.notify();
        // Left as it was: a name with spaces at its ends must not lose them.
        if let EditKind::Rename { path } = &edit.kind
            && sftp::file_name(path) == typed
        {
            return;
        }
        if name.is_empty() {
            return;
        }
        if name.contains('/') || name == "." || name == ".." {
            self.notify_error(format!("\"{name}\" can't be used as a name."), cx);
            return;
        }
        match edit.kind {
            EditKind::NewFolder => {
                let path = sftp::join(&cwd, &name);
                self.select_after_load = Some(path.clone());
                self.changing(&[&path]);
                let made = path.clone();
                self.run_op(
                    "Creating folder…",
                    move |r| Box::pin(async move { r.mkdir(&path).await }),
                    cx,
                    move |this, result, cx| {
                        this.changing(&[&made]);
                        if let Err(err) = result {
                            this.select_after_load = None;
                            this.notify_error(explain("create the folder", &err), cx);
                        }
                    },
                );
            }
            EditKind::Rename { path } => {
                let Some(dir) = sftp::parent(&path) else { return };
                let to = sftp::join(&dir, &name);
                if to == path {
                    return;
                }
                self.select_after_load = Some(to.clone());
                let old = sftp::file_name(&path).to_string();
                self.changing(&[&path, &to]);
                let renamed = [path.clone(), to.clone()];
                self.run_op(
                    "Renaming…",
                    move |r| Box::pin(async move { r.rename(&path, &to).await }),
                    cx,
                    move |this, result, cx| {
                        this.changing(&[&renamed[0], &renamed[1]]);
                        if let Err(err) = result {
                            this.select_after_load = None;
                            this.notify_error(explain(&format!("rename {old}"), &err), cx);
                        }
                    },
                );
            }
        }
    }

    fn ask_copy_move(&mut self, op: CopyOp, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let start = self.cwd.clone().unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(start).placeholder("/path/to/folder"));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_copy_move(window, cx);
            }
        });
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.dialog = Some(Dialog::CopyMove { op, paths, input, _subscription: subscription });
        cx.notify();
    }

    fn submit_copy_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::CopyMove { op, paths, input, .. }) = self.dialog.take() else { return };
        window.focus(&self.focus, cx);
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let dest = self.expand(&text);
        let taken: HashSet<String> = self.entries().iter().map(|e| e.name.clone()).collect();
        let pairs = copy_targets(op, paths, &dest, &taken);
        if pairs.is_empty() {
            // Moving to where it already is: say so rather than close without a word.
            self.notify_info("Already in that folder.", cx);
            return;
        }
        self.copy_or_move(op, pairs, dest, cx);
    }

    /// Copy or move each of `pairs` (an item and where it goes, all in `dest`) on the server, as
    /// a job in Transfers. Names already taken there are asked about first: replace them, keep
    /// both, or cancel.
    fn copy_or_move(&mut self, op: CopyOp, pairs: Vec<(String, String)>, dest: String, cx: &mut Context<Self>) {
        let Some(remote) = self.remote() else {
            self.notify_error("Not connected.", cx);
            return;
        };
        let task = taken_names(remote, pairs.iter().map(|(_, to)| to.clone()).collect());
        let seq = self.connect_seq;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                // Looked up on a connection that has since gone: nothing to ask or start.
                _ if this.connect_seq != seq => {}
                Ok(existing) if existing.is_empty() => this.start_on_server(op.into(), on_server_items(pairs), false, cx),
                Ok(existing) => {
                    this.dialog = Some(Dialog::CopyConflict { op, pairs, dest, existing });
                    cx.notify();
                }
                Err(err) => {
                    let verb = if op == CopyOp::Copy { "copy" } else { "move" };
                    this.notify_error(explain(verb, &err), cx);
                }
            });
        })
        .detach();
    }

    /// "Keep both" on the copy and move conflict dialog: the items whose names are taken in
    /// `dest` go there under free names ("app (1).conf").
    fn copy_or_move_keeping_both(&mut self, op: CopyOp, pairs: Vec<(String, String)>, dest: String, existing: Vec<String>, cx: &mut Context<Self>) {
        let mut taken = names_in(&dest, self.cwd.as_deref(), self.entries(), &existing);
        // Nor a name another of the items goes to.
        taken.extend(pairs.iter().map(|(_, to)| sftp::file_name(to).to_string()));
        self.with_names_taken_in(dest.clone(), taken, move |this, taken, cx| {
            let pairs = keep_both_targets(pairs, &dest, &existing, taken);
            this.start_on_server(op.into(), on_server_items(pairs), false, cx);
        }, cx);
    }

    /// Start a copy, move or delete on the server as a job in Transfers, where it shows its
    /// progress and can be canceled.
    fn start_on_server(&mut self, op: ServerOp, items: Vec<(String, Option<String>)>, replace: bool, cx: &mut Context<Self>) {
        if items.is_empty() {
            return;
        }
        let Some(remote) = self.remote() else {
            self.notify_error("Not connected.", cx);
            return;
        };
        let changed: Vec<&str> = items
            .iter()
            .flat_map(|(from, to)| {
                // A copy leaves what it copies as it was.
                let from = (op != ServerOp::Copy).then_some(from.as_str());
                from.into_iter().chain(to.as_deref())
            })
            .collect();
        self.changing(&changed);
        let source = cx.entity().downgrade();
        let host = self.host_label.clone();
        let (name, is_dir) = match items.as_slice() {
            [(path, _)] => (sftp::file_name(path).to_string(), self.entries().iter().any(|e| &e.path == path && e.is_dir())),
            many => (plural(many.len(), "item"), false),
        };
        self.transfers.update(cx, |t, cx| t.start(Job::OnServer { op, items, replace }, name, is_dir, host, source, remote, cx));
    }

    /// Rows dropped on a folder: move this browser's own there, copy another's from its server.
    fn drop_files(&mut self, dragged: &DraggedFiles, dest: String, cx: &mut Context<Self>) {
        // Not again for the folder on screen, around the row it was dropped on.
        cx.stop_propagation();
        match dragged.paths_for(cx.entity_id()) {
            Some(paths) => self.move_into(paths.to_vec(), dest, cx),
            None => self.copy_from(dragged, dest, cx),
        }
    }

    /// Rows dragged here from another browser: copy them from its server into `dest`, asking
    /// first when names are taken there.
    fn copy_from(&mut self, dragged: &DraggedFiles, dest: String, cx: &mut Context<Self>) {
        let Some(browser) = dragged.browser.upgrade() else { return };
        let (from_remote, host, items) = {
            let from = browser.read(cx);
            let items = with_kinds(&dragged.paths, from.entries());
            (from.remote().filter(|r| r.is_connected()), from.host_label.clone(), items)
        };
        let Some(from_remote) = from_remote else {
            self.notify_error(format!("Not connected to {host}. Nothing was copied."), cx);
            return;
        };
        if self.cwd.as_deref() == Some(dest.as_str()) && self.dir_access.write == Allowed::No {
            self.notify_error(format!("You don't have permission to write to {dest}. Nothing was copied."), cx);
            return;
        }
        let Some(remote) = self.remote() else {
            self.notify_error("Not connected.", cx);
            return;
        };
        let from = CopiedFrom { browser: dragged.browser.clone(), host, endpoint: from_remote.endpoint.clone() };
        let copy = CopyFromServer { from, items, dest };
        let targets = copy.items.iter().map(|(path, _)| sftp::join(&copy.dest, sftp::file_name(path))).collect();
        let task = taken_names(remote, targets);
        let seq = self.connect_seq;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                // Looked up on a connection that has since gone: nothing to ask or start.
                _ if this.connect_seq != seq => {}
                Ok(existing) if existing.is_empty() => this.start_copies(copy, false, None, cx),
                Ok(existing) => {
                    this.dialog = Some(Dialog::CopyFromConflict { copy, existing });
                    cx.notify();
                }
                Err(err) => this.notify_error(explain(&format!("copy to {}", copy.dest), &err), cx),
            });
        })
        .detach();
    }

    /// "Keep both" on the dialog asking about a copy from another server: the items whose names
    /// are taken get free ones.
    fn copy_from_keeping_both(&mut self, copy: CopyFromServer, existing: Vec<String>, cx: &mut Context<Self>) {
        let taken = names_in(&copy.dest, self.cwd.as_deref(), self.entries(), &existing);
        let dir = copy.dest.clone();
        self.with_names_taken_in(dir, taken, move |this, taken, cx| this.start_copies(copy, false, Some(taken), cx), cx);
    }

    /// Start a copy from another server for each item, as jobs in Transfers. `replace` and
    /// `taken` as for [`Self::start_uploads`].
    fn start_copies(
        &mut self, copy: CopyFromServer, replace: bool, taken: Option<HashSet<String>>, cx: &mut Context<Self>,
    ) {
        let Some(remote) = self.remote() else { return };
        let source = cx.entity().downgrade();
        let host = self.host_label.clone();
        let CopyFromServer { from, items, dest } = copy;
        let names = free_names(items.iter().map(|(path, _)| sftp::file_name(path).to_string()), taken);
        let targets: Vec<String> = names.iter().map(|name| sftp::join(&dest, name)).collect();
        self.changing(&targets.iter().map(String::as_str).collect::<Vec<_>>());
        self.transfers.update(cx, |t, cx| {
            for ((path, is_dir), name) in items.into_iter().zip(names) {
                let (from, dest, host, source) = (from.clone(), dest.clone(), host.clone(), source.clone());
                t.start_copy_from(from, path, dest, name, replace, is_dir, host, source, remote.clone(), cx);
            }
        });
    }

    /// Move entries dragged onto a folder.
    fn move_into(&mut self, paths: Vec<String>, dest: String, cx: &mut Context<Self>) {
        let pairs: Vec<(String, String)> = paths
            .into_iter()
            .filter(|p| p != &dest && sftp::parent(p).as_deref() != Some(dest.as_str()) && !dest.starts_with(&format!("{p}/")))
            .map(|p| {
                let to = sftp::join(&dest, sftp::file_name(&p));
                (p, to)
            })
            .collect();
        if pairs.is_empty() {
            return;
        }
        self.copy_or_move(CopyOp::Move, pairs, dest, cx);
    }

    fn ask_delete(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        if self.dir_access.write == Allowed::No {
            self.notify_error("You don't have permission to delete here: the folder isn't writable for you.", cx);
            return;
        }
        // Looked up once: the dialog is drawn many times, and there may be thousands of them.
        let folders = any_folder(&paths, self.entries());
        self.dialog = Some(Dialog::Delete { paths: paths.into(), folders });
        cx.notify();
    }

    fn delete(&mut self, paths: &[String], cx: &mut Context<Self>) {
        self.start_on_server(ServerOp::Delete, paths.iter().map(|path| (path.clone(), None)).collect(), false, cx);
    }

    fn copy_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let n = paths.len();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")));
        self.notify_info(if n == 1 { "Path copied.".to_string() } else { format!("{n} paths copied.") }, cx);
    }

    /// Take the terminal to `entry`: into it if it is a folder, else into the folder it is in.
    /// The browser follows to the same folder.
    fn jump_to(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        let dir = if entry.is_dir() {
            self.navigate(entry.path.clone(), cx);
            entry.path.clone()
        } else {
            match sftp::parent(&entry.path) {
                Some(parent) => parent,
                None => return,
            }
        };
        if !needs_posix_shell(&dir) {
            cx.emit(BrowserEvent::JumpTo(dir));
            return;
        }
        let Some(remote) = self.remote() else {
            self.notify_error("Not connected.", cx);
            return;
        };
        let asked = sftp::spawn(async move { remote.has_posix_shell().await });
        cx.spawn(async move |this, cx| {
            let posix = asked.await.unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                if posix {
                    cx.emit(BrowserEvent::JumpTo(dir));
                } else {
                    this.notify_error("This server's shell might run part of this folder's name as a command, so it isn't typed for you.", cx);
                }
            });
        })
        .detach();
    }

    /// The terminal couldn't take the `cd` (see `TerminalView::run_line`).
    pub fn jump_refused(&mut self, cx: &mut Context<Self>) {
        self.notify_error("The terminal isn't at a shell prompt (a program is running or the session ended).", cx);
    }

    /// Change the saved favorites with `change`, and save them. Returns whether they were saved;
    /// if not, a notice says why.
    fn change_favorites(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Favorites)) -> bool {
        let saved = self.favorites.update(cx, |store, cx| store.change(change, cx));
        let ok = saved.is_ok();
        if let Err(message) = saved {
            self.show_notice(message.into(), true, cx);
        }
        ok
    }

    fn add_favorite(&mut self, path: String, host_only: bool, cx: &mut Context<Self>) {
        let host = host_only.then(|| self.host_id.clone());
        let saved = self.change_favorites(cx, |favs| {
            favs.add(&path, host.as_deref());
        });
        if !saved {
            return;
        }
        let scope = if host_only { format!("for {}", self.host_label) } else { "for all hosts".to_string() };
        let name = match sftp::file_name(&path) {
            "" => "/",
            name => name,
        };
        self.notify_info(format!("Added {name} to favorites {scope}."), cx);
    }

    fn open_favorite(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_favorites(window, cx);
        self.navigate(path, cx);
    }

    fn start_favorite_rename(&mut self, id: String, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                this.commit_favorite_rename(cx);
                // Renamed with Enter: the keyboard stays in the favorites list.
                if matches!(event, InputEvent::PressEnter { .. }) {
                    window.focus(&this.favorites_focus, cx);
                }
                cx.notify();
            }
            _ => {}
        });
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.favorite_rename = Some((id, input, subscription));
        cx.notify();
    }

    /// Keep the name typed for the favorite being renamed, if one is.
    fn commit_favorite_rename(&mut self, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.favorite_rename.take() else { return };
        let name = input.read(cx).value().to_string();
        self.change_favorites(cx, |favs| favs.rename(&id, &name));
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if key == "escape" {
            if self.popup.is_open() {
                return;
            }
            if self.edit.is_some() {
                self.cancel_edit(window, cx);
            } else if self.dialog.is_some() {
                self.close_dialog(window, cx);
            } else if self.favorite_rename.is_some() {
                // Renaming a favorite: Escape ends the rename, not the whole list.
                self.favorite_rename = None;
                window.focus(&self.favorites_focus, cx);
            } else if self.favorites_open {
                self.close_favorites(window, cx);
            } else if self.editing_path {
                self.editing_path = false;
                window.focus(&self.focus, cx);
            } else {
                self.selected.clear();
                self.selection_cache.invalidate();
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Everything else only when the list itself has the focus (not a text field).
        if !self.focus.is_focused(window) {
            return;
        }
        // The delete question keeps the focus on the list: Enter answers it, as its button does.
        if key == "enter" && !mods.modified()
            && let Some(Dialog::Delete { paths, .. }) = &self.dialog
        {
            let paths = paths.clone();
            self.dialog = None;
            self.delete(&paths, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.dialog.is_some() {
            return;
        }
        let handled = match (key, mods.control || mods.platform, mods.alt, mods.shift) {
            ("up" | "down" | "pageup" | "pagedown" | "home" | "end", false, false, extend) => {
                self.move_cursor(key, extend, cx);
                true
            }
            ("enter", false, false, false) => {
                self.open_selection(cx);
                true
            }
            ("backspace", false, false, false) | ("up", false, true, false) => {
                self.go_up(cx);
                true
            }
            ("left", false, true, false) => {
                self.go_back(cx);
                true
            }
            ("right", false, true, false) => {
                self.go_forward(cx);
                true
            }
            ("f5", ..) | ("r", true, false, false) => {
                self.refresh(cx);
                true
            }
            ("f2", false, false, false) => {
                if self.selected.len() == 1 && let Some(path) = self.selected.iter().next() {
                    self.start_rename(path.clone(), window, cx);
                }
                true
            }
            ("delete", false, false, false) => {
                let paths = self.selected_entries().map(|e| e.path.clone()).collect();
                self.ask_delete(paths, cx);
                true
            }
            ("a", true, false, false) => {
                self.select_all(cx);
                true
            }
            ("l", true, false, false) => {
                self.edit_path(window, cx);
                true
            }
            ("n", true, false, true) => {
                self.start_new_folder(window, cx);
                true
            }
            ("h", true, false, false) => {
                self.set_show_hidden(!self.show_hidden, cx);
                true
            }
            ("f10", false, false, true) | ("menu", false, false, false) => {
                self.open_menu_from_keyboard(window, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    /// The keyboard is in the list and was last used: the row it is on wears the focus ring,
    /// or the list does until the keyboard is on a row.
    fn keyboard_in_list(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && window.last_input_was_keyboard()
    }

    /// A click on a toolbar button leaves the keyboard in the list, as before the buttons
    /// could take focus: arrows still move through the files afterwards. The path field
    /// keeps it while it is being typed in.
    fn keep_list_focus(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editing_path {
            window.focus(&self.focus, cx);
        }
    }

    /// Close the favorites list; the keyboard goes back to the files if it was in the list.
    fn close_favorites(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.favorites_open = false;
        self.favorite_rename = None;
        if self.favorites_focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Open the menu `build` makes at `position` (window coordinates).
    fn open_popup(
        &mut self, position: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
    ) {
        self.popup = Popup::open(position, |this: &mut Self, _| &mut this.popup, window, cx, build);
    }

    /// The menu of the selected rows (or of the folder, with none), from the keyboard: beside
    /// the row the keyboard is on, or at the top of the list.
    fn open_menu_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (bounds, offset) = {
            let state = self.scroll.0.borrow();
            (state.base_handle.bounds(), state.base_handle.offset())
        };
        let row = self.cursor.as_ref().or(self.anchor.as_ref()).filter(|p| self.selected.contains(*p)).and_then(|p| self.visible_index(p));
        let y = match row {
            Some(ix) => bounds.top() + offset.y + px(4. + ROW_HEIGHT * (ix + self.has_parent() as usize + 1) as f32),
            None => bounds.top() + px(4.),
        };
        let position = gpui::point(bounds.left() + px(36.), y.clamp(bounds.top(), bounds.bottom().max(bounds.top())));
        if self.selected.is_empty() {
            self.open_folder_menu(position, window, cx);
        } else {
            self.open_entry_menu(position, window, cx);
        }
        cx.notify();
    }

    /// The menu of the folder shown at `position`.
    fn open_folder_menu(&mut self, position: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (cwd, show_hidden, connected) = (self.cwd.clone(), self.show_hidden, self.remote().is_some());
        self.open_popup(position, window, cx, move |menu, _, _| folder_menu(menu, &view, cwd, show_hidden, connected));
    }

    /// The menu of the selected rows at `position`.
    fn open_entry_menu(&mut self, position: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let targets = self.selection();
        let dir_write = self.dir_access.write;
        let favorites = self.favorites.read(cx).data.clone();
        let host = self.host_id.clone();
        let (extras, terminal) = (self.menu_extras, self.terminal);
        self.open_popup(position, window, cx, move |menu, _, _| {
            entry_menu(menu, &view, targets, dir_write, &favorites, &host, extras, terminal)
        });
    }

    fn edit_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.cwd.clone().unwrap_or_default();
        self.editing_path = true;
        self.path_input.update(cx, |state, cx| {
            state.set_value(cwd, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        cx.notify();
    }
}

/// "Couldn't delete app.log: Permission denied (EACCES)", plus what that means here.
fn explain(action: &str, err: &OpError) -> String {
    let hint = match err.kind {
        ErrorKind::PermissionDenied => " You don't have permission for this on the server.",
        ErrorKind::Connection => " Check the session's connection and try again.",
        _ => "",
    };
    format!("Couldn't {action}: {}.{hint}", err.message.trim_end_matches('.'))
}

fn list_names(names: &[&str]) -> String {
    match names {
        [one] => format!("\"{one}\""),
        [first, rest @ ..] => format!("\"{first}\" and {} more", rest.len()),
        [] => String::new(),
    }
}

/// Why `names` (pipes, sockets, devices) can't be "downloaded" or "uploaded".
fn not_transferable(names: &[&str], done: &str) -> String {
    let named = list_names(names);
    if names.len() == 1 {
        format!("{named} isn't a file or folder, so it can't be {done}.")
    } else {
        format!("{named} aren't files or folders, so they can't be {done}.")
    }
}

/// The name a local file or folder gets on the server.
fn upload_name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "upload".into())
}

/// The names uploads get on the server. With `taken` (Keep both), a name in it, or given to
/// an earlier upload of the same batch, becomes a free one: "app (1).conf".
fn upload_names(paths: &[PathBuf], taken: Option<HashSet<String>>) -> Vec<String> {
    free_names(paths.iter().map(|p| upload_name(p)), taken)
}

/// `names` as they are, or with `taken` (Keep both), each in it or given to an earlier one of
/// them made free: "app (1).conf".
fn free_names(names: impl Iterator<Item = String>, taken: Option<HashSet<String>>) -> Vec<String> {
    let Some(mut taken) = taken else { return names.collect() };
    names
        .map(|name| {
            let name = sftp::unique_name(&name, |n| taken.contains(n));
            taken.insert(name.clone());
            name
        })
        .collect()
}

/// A copy's or move's items as Transfers takes them.
fn on_server_items(pairs: Vec<(String, String)>) -> Vec<(String, Option<String>)> {
    pairs.into_iter().map(|(from, to)| (from, Some(to))).collect()
}

/// Where each item goes with "Keep both": the ones whose names are `existing` in `dest` get a
/// free name, one not in `taken` (which holds the names there and those of the other items).
fn keep_both_targets(pairs: Vec<(String, String)>, dest: &str, existing: &[String], mut taken: HashSet<String>) -> Vec<(String, String)> {
    let existing: HashSet<&str> = existing.iter().map(String::as_str).collect();
    pairs
        .into_iter()
        .map(|(from, to)| {
            let name = sftp::file_name(&to).to_string();
            if !existing.contains(name.as_str()) {
                return (from, to);
            }
            let free = sftp::unique_name(&name, |n| taken.contains(n));
            taken.insert(free.clone());
            (from, sftp::join(dest, &free))
        })
        .collect()
}

/// How long to wait before listing a folder again that transfers go on changing, `since` its last
/// listing arrived, which took `took`: at least a second between them, and most of the time free on
/// a slow link.
fn wait_to_list(since: Duration, took: Duration) -> Duration {
    (took * 5).clamp(Duration::from_secs(1), Duration::from_secs(15)).saturating_sub(since)
}

/// The file names of those of `paths` the server already has. Asked together: one at a time,
/// a thousand dropped files would wait a thousand round trips before the first upload starts.
fn taken_names(remote: Arc<Remote>, paths: Vec<String>) -> impl Future<Output = Result<Vec<String>, OpError>> {
    let task = sftp::spawn(async move {
        use futures::{StreamExt as _, TryStreamExt as _};
        let checks: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let remote = remote.clone();
                async move { remote.exists(&path).await.map(|exists| exists.then(|| sftp::file_name(&path).to_string())) }
            })
            .collect();
        let taken: Vec<Option<String>> = futures::stream::iter(checks).buffered(sftp::LOOKUPS).try_collect().await?;
        Ok::<_, OpError>(taken.into_iter().flatten().collect::<Vec<_>>())
    });
    async move { task.await.and_then(|r| r) }
}

/// Each of `paths` and whether it is a folder among `entries`.
fn with_kinds(paths: &[String], entries: &[Entry]) -> Vec<(String, bool)> {
    let folders: HashSet<&str> = entries.iter().filter(|e| e.is_dir()).map(|e| e.path.as_str()).collect();
    paths.iter().map(|path| (path.clone(), folders.contains(path.as_str()))).collect()
}

/// Whether any of `paths` is a folder among `entries`.
fn any_folder(paths: &[String], entries: &[Entry]) -> bool {
    let paths: HashSet<&str> = paths.iter().map(String::as_str).collect();
    entries.iter().any(|e| e.is_dir() && paths.contains(e.path.as_str()))
}

/// The title and text of a dialog asking whether to replace the items named `existing` in
/// `folder`: `one` is what a single one is called ("file"), and `when` finishes "Replacing
/// overwrites it once …".
fn conflict_text(existing: &[String], one: &str, folder: &str, when: &str, p: AppPalette) -> (String, AnyElement) {
    let names = existing.iter().take(3).map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
    let more = existing.len().saturating_sub(3);
    let title = if existing.len() == 1 { format!("Replace the existing {one}?") } else { format!("Replace {} existing items?", existing.len()) };
    let body = div()
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(p.text_muted)
        .child(format!(
            "{names}{} already exist{} in {folder}. Replacing overwrites {} once {when}.",
            if more > 0 { format!(" and {more} more") } else { String::new() },
            if existing.len() == 1 { "s" } else { "" },
            if existing.len() == 1 { "it" } else { "them" },
        ))
        .into_any_element();
    (title, body)
}

/// The names known to be taken in `dir`: those found there (`existing`), and everything in
/// it when it is the folder on screen.
fn names_in(dir: &str, cwd: Option<&str>, entries: &[Entry], existing: &[String]) -> HashSet<String> {
    let mut taken: HashSet<String> = existing.iter().cloned().collect();
    if cwd == Some(dir) {
        taken.extend(entries.iter().map(|e| e.name.clone()));
    }
    taken
}

/// The row `key` leads to from row `current` of a list of `rows` that moves `page` rows with Page
/// Up and Down. With the keyboard on no row yet, Up starts at the bottom and the rest at the top.
fn next_row(key: &str, current: Option<usize>, rows: usize, page: usize) -> usize {
    let last = rows.saturating_sub(1);
    match (key, current) {
        ("home", _) => 0,
        ("end", _) | ("up", None) => last,
        (_, None) => 0,
        ("up", Some(row)) => row.saturating_sub(1),
        ("pageup", Some(row)) => row.saturating_sub(page),
        ("pagedown", Some(row)) => (row + page).min(last),
        (_, Some(row)) => (row + 1).min(last),
    }
}

/// Select the requested path if visible, otherwise keep only selections still on screen.
/// A single selection needs no temporary set of every path in the folder.
fn restore_selection(entries: &[Entry], rows: &[usize], selected: &mut HashSet<String>, target: Option<&str>) -> bool {
    let visible = || rows.iter().map(|&i| entries[i].path.as_str());
    if let Some(path) = target && visible().any(|p| p == path) {
        *selected = HashSet::from([path.to_string()]);
        return true;
    }
    if selected.len() <= 1 {
        selected.retain(|path| visible().any(|p| p == path));
    } else {
        let paths: HashSet<&str> = visible().collect();
        selected.retain(|path| paths.contains(path.as_str()));
    }
    false
}

/// Stack-allocated permission key with the exact lexicographical order of `Entry::mode_string`.
fn mode_bytes(mode: Option<u32>) -> [u8; 10] {
    let Some(mode) = mode else {
        // '?' (63) never matches a valid file-type byte ('-'=45, 'b'=98, 'c'=99, 'd'=100, 'l'=108,
        // 'p'=112, 's'=115), so byte 0 always decides any comparison involving an unknown mode.
        return [b'?', 0, 0, 0, 0, 0, 0, 0, 0, 0];
    };
    let kind = match mode & 0o170000 {
        0o040000 => b'd',
        0o120000 => b'l',
        0o020000 => b'c',
        0o060000 => b'b',
        0o010000 => b'p',
        0o140000 => b's',
        _ => b'-',
    };
    let mut out = [kind, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut pos = 1;
    for (shift, special, special_char) in [(6, 0o4000, b's'), (3, 0o2000, b's'), (0, 0o1000, b't')] {
        let bits = (mode >> shift) & 0o7;
        out[pos] = if bits & 0o4 != 0 { b'r' } else { b'-' };
        out[pos + 1] = if bits & 0o2 != 0 { b'w' } else { b'-' };
        let x = bits & 0o1 != 0;
        out[pos + 2] = match (mode & special != 0, x) {
            (true, true) => special_char,
            (true, false) => special_char.to_ascii_uppercase(),
            (false, true) => b'x',
            (false, false) => b'-',
        };
        pos += 3;
    }
    out
}

/// Build the visible row order for `entries`: folders first, then files, sorted by `key`/`asc`.
/// Partitions folders and files once up front and packs sort keys into compact contiguous slices
/// so the `O(N log N)` sort avoids random-access jumps across large `Entry` structs and heap
/// allocations for permission strings.
fn sort_rows(entries: &[Entry], show_hidden: bool, (key, asc): (SortKey, bool)) -> Vec<usize> {
    let mut dir_count = 0usize;
    let mut file_count = 0usize;
    for entry in entries {
        if show_hidden || !entry.is_hidden() {
            if entry.is_dir() { dir_count += 1 } else { file_count += 1 }
        }
    }
    let mut rows = Vec::with_capacity(dir_count + file_count);
    let orient = |order: std::cmp::Ordering, ia: usize, ib: usize| {
        let order = if asc { order } else { order.reverse() };
        order.then_with(|| ia.cmp(&ib))
    };
    match key {
        SortKey::Name => {
            let mut dirs: Vec<(&str, usize)> = Vec::with_capacity(dir_count);
            let mut files: Vec<(&str, usize)> = Vec::with_capacity(file_count);
            for (i, entry) in entries.iter().enumerate() {
                if show_hidden || !entry.is_hidden() {
                    if entry.is_dir() { dirs.push((&entry.name, i)) } else { files.push((&entry.name, i)) }
                }
            }
            dirs.sort_unstable_by(|&(na, ia), &(nb, ib)| orient(natural_cmp(na, nb), ia, ib));
            files.sort_unstable_by(|&(na, ia), &(nb, ib)| orient(natural_cmp(na, nb), ia, ib));
            rows.extend(dirs.into_iter().map(|(_, i)| i));
            rows.extend(files.into_iter().map(|(_, i)| i));
        }
        SortKey::Size => {
            let mut dirs: Vec<(Option<u64>, &str, usize)> = Vec::with_capacity(dir_count);
            let mut files: Vec<(Option<u64>, &str, usize)> = Vec::with_capacity(file_count);
            for (i, entry) in entries.iter().enumerate() {
                if show_hidden || !entry.is_hidden() {
                    let item = (entry.size, entry.name.as_str(), i);
                    if entry.is_dir() { dirs.push(item) } else { files.push(item) }
                }
            }
            let cmp = |&(sa, na, ia): &(Option<u64>, &str, usize), &(sb, nb, ib): &(Option<u64>, &str, usize)| {
                orient(sa.cmp(&sb).then_with(|| natural_cmp(na, nb)), ia, ib)
            };
            dirs.sort_unstable_by(cmp);
            files.sort_unstable_by(cmp);
            rows.extend(dirs.into_iter().map(|(_, _, i)| i));
            rows.extend(files.into_iter().map(|(_, _, i)| i));
        }
        SortKey::Modified => {
            let mut dirs: Vec<(Option<u32>, &str, usize)> = Vec::with_capacity(dir_count);
            let mut files: Vec<(Option<u32>, &str, usize)> = Vec::with_capacity(file_count);
            for (i, entry) in entries.iter().enumerate() {
                if show_hidden || !entry.is_hidden() {
                    let item = (entry.mtime, entry.name.as_str(), i);
                    if entry.is_dir() { dirs.push(item) } else { files.push(item) }
                }
            }
            let cmp = |&(ma, na, ia): &(Option<u32>, &str, usize), &(mb, nb, ib): &(Option<u32>, &str, usize)| {
                orient(ma.cmp(&mb).then_with(|| natural_cmp(na, nb)), ia, ib)
            };
            dirs.sort_unstable_by(cmp);
            files.sort_unstable_by(cmp);
            rows.extend(dirs.into_iter().map(|(_, _, i)| i));
            rows.extend(files.into_iter().map(|(_, _, i)| i));
        }
        SortKey::Perms => {
            let mut dirs: Vec<([u8; 10], &str, usize)> = Vec::with_capacity(dir_count);
            let mut files: Vec<([u8; 10], &str, usize)> = Vec::with_capacity(file_count);
            for (i, entry) in entries.iter().enumerate() {
                if show_hidden || !entry.is_hidden() {
                    let item = (mode_bytes(entry.mode), entry.name.as_str(), i);
                    if entry.is_dir() { dirs.push(item) } else { files.push(item) }
                }
            }
            let cmp = |&(pa, na, ia): &([u8; 10], &str, usize), &(pb, nb, ib): &([u8; 10], &str, usize)| {
                orient(pa.cmp(&pb).then_with(|| natural_cmp(na, nb)), ia, ib)
            };
            dirs.sort_unstable_by(cmp);
            files.sort_unstable_by(cmp);
            rows.extend(dirs.into_iter().map(|(_, _, i)| i));
            rows.extend(files.into_iter().map(|(_, _, i)| i));
        }
    }
    rows
}

/// Case-insensitive, with numbers compared by value ("file2" before "file10"). Walks both names
/// in place with a tight ASCII fast path so sorting large folders avoids per-byte `Option`
/// matching and iterator setup.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < ab.len() && j < bb.len() {
        let (x, y) = (ab[i], bb[j]);
        if (x | y) < 0x80 {
            if x.is_ascii_digit() && y.is_ascii_digit() {
                let mut za = i;
                while za < ab.len() && ab[za] == b'0' {
                    za += 1;
                }
                let mut end_a = za;
                while end_a < ab.len() && ab[end_a].is_ascii_digit() {
                    end_a += 1;
                }
                let mut zb = j;
                while zb < bb.len() && bb[zb] == b'0' {
                    zb += 1;
                }
                let mut end_b = zb;
                while end_b < bb.len() && bb[end_b].is_ascii_digit() {
                    end_b += 1;
                }
                let order = (end_a - za).cmp(&(end_b - zb)).then_with(|| ab[za..end_a].cmp(&bb[zb..end_b]));
                if order != Ordering::Equal {
                    return order;
                }
                (i, j) = (end_a, end_b);
                continue;
            }
            let (lx, ly) = (x.to_ascii_lowercase(), y.to_ascii_lowercase());
            if lx != ly {
                return lx.cmp(&ly);
            }
            i += 1;
            j += 1;
        } else {
            // `i` and `j` only ever move by whole characters.
            let (cx, cy) = (a[i..].chars().next().unwrap_or_default(), b[j..].chars().next().unwrap_or_default());
            let order = cx.to_lowercase().cmp(cy.to_lowercase());
            if order != Ordering::Equal {
                return order;
            }
            i += cx.len_utf8();
            j += cy.len_utf8();
        }
    }
    (ab.len() - i).cmp(&(bb.len() - j))
}

fn format_time(mtime: Option<u32>) -> String {
    mtime.and_then(|t| crate::text::local_date_time(t as i64)).unwrap_or_else(|| "—".into())
}

/// Who owns it and what the signed-in user may do, for the lock and permission tooltips.
fn permission_text(entry: &Entry, me: &Identity) -> String {
    let who = |uid: Option<u32>| match (uid, me.uid) {
        (Some(u), Some(mine)) if u == mine => format!("{} (you)", me.name.clone().unwrap_or_else(|| u.to_string())),
        (Some(0), _) => "root".into(),
        (Some(u), _) => format!("uid {u}"),
        (None, _) => "unknown".into(),
    };
    let group = |gid: Option<u32>| match gid {
        Some(g) => me.group_name(g).map(|n| format!("{n} (yours)")).unwrap_or_else(|| format!("gid {g}")),
        None => "unknown".into(),
    };
    let mark = |a: Allowed| match a {
        Allowed::Yes => "yes",
        Allowed::No => "no",
        Allowed::Unknown => "?",
    };
    let mut text = format!("{} · owner {} · group {}", entry.mode_string(), who(entry.uid), group(entry.gid));
    if entry.access == Access::UNKNOWN {
        text.push_str("\nWhat you may do here couldn't be worked out.");
    } else {
        let a = entry.access;
        text.push_str(&format!("\nYou: read {} · write {} · {} {}", mark(a.read), mark(a.write), if entry.is_dir() { "enter" } else { "execute" }, mark(a.exec)));
        if entry.locked() {
            text.push_str(if entry.is_dir() {
                "\nYou can't open this folder."
            } else {
                "\nYou can't read this file, so it can't be downloaded."
            });
        }
    }
    text
}

fn file_icon(entry: &Entry) -> &'static str {
    if entry.is_dir() {
        return if entry.link { "folder-symlink" } else { "folder" };
    }
    if entry.link {
        return "file-symlink";
    }
    let Some((_, ext)) = entry.name.rsplit_once('.') else { return "file-text" };
    if ext.len() > 10 || !ext.is_ascii() {
        return "file-text";
    }
    let mut lower = [0u8; 10];
    for (dst, &b) in lower.iter_mut().zip(ext.as_bytes()) {
        *dst = b.to_ascii_lowercase();
    }
    match std::str::from_utf8(&lower[..ext.len()]).unwrap_or("") {
        "conf" | "cfg" | "ini" | "toml" | "yaml" | "yml" | "env" | "service" | "properties" => "file-cog",
        "sh" | "bash" | "zsh" | "ps1" | "py" | "rb" | "pl" => "file-terminal",
        "rs" | "js" | "ts" | "go" | "c" | "h" | "cpp" | "java" | "php" | "html" | "css" | "json" | "xml" | "sql" => "file-code",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" => "file-image",
        "zip" | "gz" | "tgz" | "tar" | "bz2" | "xz" | "7z" | "rar" | "zst" => "file-archive",
        "csv" | "tsv" | "xlsx" => "sheet",
        _ => "file-text",
    }
}

// ---- rendering --------------------------------------------------------------------

/// A folder that files dragged over it would go into: a ring in the brand color on the hover
/// fill, so it stands apart from a selected row and the row's text stays readable.
fn drop_target(s: gpui::StyleRefinement, p: AppPalette) -> gpui::StyleRefinement {
    crate::ui::widgets::focus_outline(s.bg(p.hover).text_color(p.hover_text), p.brand)
}

/// The focus ring of the list's keyboard row, inside its edge so the columns don't move.
fn keyboard_ring(p: AppPalette) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: p.focus,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.5),
        inset: true,
    }]
}

/// What every control in the browser shares: a button for screen readers, named `label`, and
/// a Tab stop with the focus ring while it can be used. One that can't is skipped by Tab.
fn control(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, enabled: bool, p: AppPalette) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .when(enabled, |el| el.tab_index(0).focus_visible(move |s| focus_outline(s, p.focus)))
}

/// A tooltip's name and the shortcut in its brackets: "Refresh (F5)" is ("Refresh", Some("F5")).
/// Screen readers announce the shortcut on its own, after the name.
fn split_shortcut(tip: &str) -> (&str, Option<&str>) {
    match tip.strip_suffix(')').and_then(|t| t.rsplit_once(" (")) {
        Some((name, keys)) => (name, Some(keys)),
        None => (tip, None),
    }
}

/// A toolbar button with its name as a tooltip. Screen readers get the name and the shortcut
/// apart.
fn tool_button(id: impl Into<gpui::ElementId>, icon: &str, tip: &'static str, enabled: bool, p: AppPalette) -> gpui::Stateful<gpui::Div> {
    let (label, keys) = split_shortcut(tip);
    icon_button_sized(id, icon, label, IconButtonSize::Toolbar, enabled, p)
        .when_some(keys, |el, keys| el.aria_keyshortcuts(keys))
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
}

/// A bordered toolbar button with an icon and, when there is room, a label.
fn labeled_button(
    id: &'static str,
    icon: &str,
    label: &'static str,
    show_label: bool,
    enabled: bool,
    p: AppPalette,
) -> gpui::Stateful<gpui::Div> {
    let fg = if enabled { p.text } else { disabled_color(p) };
    control(id, label, enabled, p)
        .h(px(30.))
        .px(px(if show_label { 10. } else { 7. }))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.))
        .rounded(p.corner(8.))
        .border_1()
        .border_color(p.border)
        .bg(p.hover)
        .text_size(px(12.5))
        .font_weight(crate::theme::MEDIUM)
        .text_color(fg)
        .when(enabled, |el| el.cursor_pointer().hover(move |s| s.bg(p.open_fill())))
        .when(!show_label, |el| el.tooltip(move |window, cx| Tooltip::new(label).build(window, cx)))
        .child(icon_el(icon, 14., if enabled { p.text_muted } else { disabled_color(p) }))
        .when(show_label, |el| el.child(label))
}

impl FileBrowser {
    fn render_header(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (dot, state) = match &self.conn {
            Conn::Ready(_) => (p.success, "Connected"),
            Conn::Connecting => (p.warning, "Connecting"),
            Conn::Waiting(_) => (p.text_faint, "Not connected"),
            Conn::Failed(_) => (p.danger, "Unavailable"),
        };
        let can_create = self.cwd.is_some() && self.dir_access.write != Allowed::No && self.remote().is_some();
        div()
            .pl(px(14.))
            .pr(px(8.))
            .pt(px(10.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::keep_list_focus))
            .child(
                div()
                    .size(px(30.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(p.corner(8.))
                    .border_1()
                    .border_color(p.border)
                    .child(icon_el("folder-open", 15., p.text_muted)),
            )
            .child(
                div()
                    .id("sftp-title")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .tooltip(move |window, cx| Tooltip::new(state).build(window, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(format!("{} — {}", self.protocol, self.host_label)),
                            )
                            .child(
                                div()
                                    .id("sftp-state")
                                    .role(gpui::Role::Status)
                                    .aria_label(format!("{}: {}", self.protocol, state.to_lowercase()))
                                    .child(status_dot(dot)),
                            ),
                    )
                    .child(div().truncate().text_size(px(11.5)).text_color(p.text_faint).child(self.target.clone())),
            )
            .child(
                tool_button("sftp-new-folder", "folder-plus", "New folder (Ctrl+Shift+N)", can_create, p).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        // Not allowed here: say why, as Upload does.
                        if can_create || this.dir_access.write == Allowed::No {
                            this.start_new_folder(window, cx)
                        }
                    },
                )),
            )
            .child(tool_button("sftp-more", "ellipsis", "More", true, p).on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.open_folder_menu(event.position(), window, cx);
                cx.notify();
            })))
            .into_any_element()
    }

    fn render_toolbar(&self, p: AppPalette, selection: SelectionSummary, cx: &mut Context<Self>) -> AnyElement {
        let connected = self.remote().is_some();
        let can_back = self.history_ix > 0;
        let can_forward = self.history_ix + 1 < self.history.len();
        let can_up = self.has_parent();
        let wide = self.width >= 560.;
        let is_favorite = self.cwd.as_deref().is_some_and(|c| self.favorites.read(cx).data.contains(&self.host_id, c));
        let can_download = selection.can_download;
        let can_upload = connected && self.cwd.is_some() && self.dir_access.write != Allowed::No;
        let view = cx.entity().downgrade();

        let path_field: AnyElement = if self.editing_path {
            div()
                .flex_1()
                .min_w_0()
                // As tall as the breadcrumbs it replaces, so the toolbar doesn't shrink.
                .child(Input::new(&self.path_input).small().h(px(30.)).prefix(icon_el("hard-drive", 13., p.text_faint)))
                .into_any_element()
        } else {
            let segments = self.cwd.as_deref().map(sftp::segments).unwrap_or_default();
            // Long paths keep their last folders; the rest folds into "…".
            let room = ((self.width - if wide { 420. } else { 300. }) / 64.).max(1.) as usize;
            let skip = segments.len().saturating_sub(room + 1);
            let mut crumbs: Vec<AnyElement> = vec![];
            for (i, (name, full)) in segments.iter().enumerate() {
                if i > 0 && i <= skip {
                    if i == 1 {
                        crumbs.push(div().px(px(2.)).text_color(p.text_faint).child("…").into_any_element());
                    }
                    continue;
                }
                if i > 1 {
                    crumbs.push(div().text_color(p.text_faint).child("/").into_any_element());
                }
                let target = full.clone();
                let last = i + 1 == segments.len();
                crumbs.push(
                    control(("crumb", i), if name == "/" { "Go to /".to_string() } else { format!("Go to {full}") }, true, p)
                        .px(px(4.))
                        .h(px(22.))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(p.corner(5.))
                        .cursor_pointer()
                        .text_color(if last { p.text } else { p.text_muted })
                        .hover(|s| s.bg(p.hover).text_color(p.hover_text))
                        .drag_over::<DraggedFiles>(move |s, _, _, _| drop_target(s, p))
                        .on_drop(cx.listener({
                            let target = target.clone();
                            move |this, dragged: &DraggedFiles, _, cx| this.drop_files(dragged, target.clone(), cx)
                        }))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.navigate(target.clone(), cx)
                        }))
                        .child(if name == "/" { icon_el("hard-drive", 13., p.text_faint) } else { div().child(name.clone()).into_any_element() })
                        .into_any_element(),
                );
            }
            div()
                .id("sftp-path")
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .px(px(6.))
                .flex()
                .items_center()
                .gap(px(1.))
                .overflow_hidden()
                .rounded(p.corner(8.))
                .border_1()
                .border_color(p.border)
                .bg(p.hover)
                .text_size(px(12.5))
                .cursor_text()
                .tooltip(|window, cx| Tooltip::new("Click to type a path (Ctrl+L)").build(window, cx))
                .when(connected, |el| el.on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.edit_path(window, cx))))
                .children(crumbs)
                .into_any_element()
        };

        div()
            .px(px(10.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::keep_list_focus))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .rounded(p.corner(8.))
                    .border_1()
                    .border_color(p.border)
                    .child(tool_button("sftp-back", "chevron-left", "Back (Alt+Left)", can_back, p).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.go_back(cx),
                    )))
                    .child(tool_button("sftp-forward", "chevron-right", "Forward (Alt+Right)", can_forward, p).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.go_forward(cx)),
                    ))
                    .child(tool_button("sftp-up", "arrow-up", "Parent folder (Backspace)", can_up, p).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.go_up(cx),
                    ))),
            )
            .child(path_field)
            .child(
                control("sftp-favorites", "Favorites", connected, p)
                    .aria_expanded(self.favorites_open)
                    .size(px(30.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(p.corner(8.))
                    .border_1()
                    .border_color(if self.favorites_open { p.brand.opacity(0.6) } else { p.border })
                    .when(self.favorites_open, |el| el.bg(p.open_fill()))
                    .when(connected, |el| el.cursor_pointer().hover(move |s| s.bg(p.open_fill())))
                    .tooltip(move |window, cx| {
                        Tooltip::new(if is_favorite { "Favorites (this folder is one)" } else { "Favorites" }).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        let just_closed = this.favorites_closed_at.is_some_and(|at| at.elapsed() < Duration::from_millis(300));
                        if connected && !just_closed {
                            if this.favorites_open {
                                this.close_favorites(window, cx);
                            } else {
                                this.favorites_open = true;
                                this.favorite_rename = None;
                                window.focus(&this.favorites_focus, cx);
                            }
                            cx.notify();
                        }
                    }))
                    .child(icon_el(
                        "star",
                        15.,
                        match (connected, is_favorite) {
                            (false, _) => disabled_color(p),
                            (true, true) => p.warning,
                            (true, false) => p.text_muted,
                        },
                    )),
            )
            // Bordered as the buttons around it are.
            .child(
                div().flex_shrink_0().rounded(p.corner(8.)).border_1().border_color(p.border).child(
                    tool_button("sftp-refresh", "refresh-cw", "Refresh (F5)", connected, p)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
                ),
            )
            .child(
                labeled_button("sftp-upload", "upload", "Upload", wide, can_upload, p).on_click(cx.listener(
                    move |this, event: &ClickEvent, window, cx| {
                        if !can_upload {
                            if this.dir_access.write == Allowed::No {
                                this.notify_error("You don't have permission to upload to this folder.", cx);
                            }
                            return;
                        }
                        let view = view.clone();
                        this.open_popup(event.position(), window, cx, move |menu, _, _| {
                            menu.item(popup::item("Upload files…", None, &view, |this, window, cx| this.pick_uploads(false, window, cx)))
                                .item(popup::item("Upload folder…", None, &view, |this, window, cx| {
                                    this.pick_uploads(true, window, cx)
                                }))
                        });
                        cx.notify();
                    },
                )),
            )
            .child(labeled_button("sftp-download", "download", "Download", wide, can_download, p).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    let selection = this.selection();
                    this.download(selection, false, cx);
                },
            )))
            .into_any_element()
    }

    fn render_columns(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (key, asc) = self.sort;
        let column = |id: &'static str, label: &'static str, k: SortKey, cx: &mut Context<Self>| {
            let sorted = match (key == k, asc) {
                (false, _) => String::new(),
                (true, true) => ", sorted ascending".into(),
                (true, false) => ", sorted descending".into(),
            };
            control(id, format!("Sort by {}{sorted}", label.to_lowercase()), true, p)
                .px(px(3.))
                .mx(px(-3.))
                .rounded(p.corner(4.))
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .hover(|s| s.text_color(p.text))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_sort(k, cx)))
                .child(label)
                .when(key == k, |el| el.child(icon_el(if asc { "chevron-up" } else { "chevron-down" }, 11., p.text_muted)))
        };
        let (show_modified, show_perms) = self.columns();
        div()
            .mx(px(4.))
            .px(px(10.))
            .h(px(28.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(p.border)
            .text_size(px(11.5))
            .font_weight(crate::theme::MEDIUM)
            .text_color(p.text_faint)
            .child(div().flex_1().min_w_0().pl(px(24.)).child(column("col-name", "Name", SortKey::Name, cx)))
            .child(div().w(px(70.)).flex().justify_end().child(column("col-size", "Size", SortKey::Size, cx)))
            .when(show_modified, |el| el.child(div().w(px(118.)).child(column("col-modified", "Modified", SortKey::Modified, cx))))
            .when(show_perms, |el| el.child(div().w(px(92.)).child(column("col-perms", "Perms", SortKey::Perms, cx))))
            .child(div().w(px(20.)))
            .into_any_element()
    }

    /// Which optional columns fit: (modified, permissions).
    fn columns(&self) -> (bool, bool) {
        (self.width >= 430., self.width >= 540.)
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.global::<Appearance>().app;
        let mono: SharedString = cx.global::<Appearance>().font_family.clone();
        let (show_modified, show_perms) = self.columns();
        let has_parent = self.has_parent();
        let identity = self.identity();
        let view = cx.entity().downgrade();
        // What a drag from a selected row carries; cached across frames on `SelectionCache` so
        // scrolling with thousands of selected items doesn't scan rows or clone paths every frame.
        if !self.selected.is_empty()
            && self.selection_cache.dragged.is_none()
            && range.clone().any(|ix| {
                !(has_parent && ix == 0)
                    && self
                        .rows
                        .get(ix - has_parent as usize)
                        .is_some_and(|&ei| self.selected.contains(&self.entries()[ei].path))
            })
        {
            self.selection_dragged();
        }
        let selection = self.selection_cache.dragged.clone();
        // The row the keyboard is on, which a screen reader reads out as the arrows move.
        let keyboard_row = self.cursor.clone().or_else(|| self.anchor.clone());
        let ringed = self.keyboard_in_list(window);
        let set_size = self.rows.len() + has_parent as usize;
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            if has_parent && ix == 0 {
                out.push(self.render_parent_row(p, show_modified, show_perms, cx));
                continue;
            }
            let Some(&entry_ix) = self.rows.get(ix - has_parent as usize) else { continue };
            let entry = &self.entries()[entry_ix];
            let selected = self.selected.contains(&entry.path);
            let plain = p;
            let p = if selected { p.highlighted() } else { p };
            let locked = entry.locked();
            let renaming = matches!(&self.edit, Some(Edit { kind: EditKind::Rename { path }, .. }) if *path == entry.path);
            let perm_tip: Option<SharedString> = (locked || show_perms).then(|| permission_text(entry, &identity).into());
            // A folder's amber, lightened where it would sink into the selection's fill.
            let icon_color = if entry.is_dir() { crate::theme::legible(p.warning, p.background, 3.) } else { p.text_muted };
            let path = entry.path.clone();
            let name_color = if locked { p.text_muted } else { p.text };

            let name_cell: AnyElement = if renaming {
                let input = self.edit.as_ref().map(|e| e.input.clone()).expect("editing");
                div()
                    .flex_1()
                    .min_w_0()
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.cancel_edit(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(Input::new(&input).xsmall())
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().min_w_0().truncate().text_color(name_color).group_hover("sftp-row", |s| s.text_color(p.hover_text)).child(entry.name.clone()))
                    .when(locked, |el| {
                        let tip = perm_tip.clone().expect("perm_tip computed for locked entry");
                        el.child(
                            div()
                                .id(("lock", ix))
                                .flex_shrink_0()
                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                                .child(icon_el("lock", 12., p.text_faint)),
                        )
                    })
                    .when(entry.broken_link, |el| el.child(div().text_size(px(11.)).text_color(p.text_faint).child("broken link")))
                    .into_any_element()
            };

            let dragged: Arc<[String]> = if selected {
                Arc::clone(selection.as_ref().expect("selection drag payload cached for visible selected rows"))
            } else {
                Arc::from([path.clone()])
            };
            let label: SharedString =
                if dragged.len() == 1 { entry.name.clone().into() } else { format!("{} items", dragged.len()).into() };
            let drag = DraggedFiles { source: cx.entity_id(), browser: cx.entity().downgrade(), paths: dragged, label };
            let click_path = path.clone();
            let right_path = path.clone();
            let more_path = path.clone();
            let is_dir = entry.is_dir();
            let mtime_text = if entry.mtime.is_some() || show_modified { Some(format_time(entry.mtime)) } else { None };
            let size_text = match (entry.kind, entry.size) {
                (Kind::Dir, _) | (_, None) => None,
                (_, Some(size)) => Some(format_size(size)),
            };
            let description = {
                let mut text = match (entry.kind, &size_text) {
                    (Kind::Dir, _) => format!("{}, folder", entry.name),
                    (_, Some(size)) => format!("{}, {size}", entry.name),
                    (_, None) => entry.name.clone(),
                };
                if entry.mtime.is_some()
                    && let Some(modified) = &mtime_text
                {
                    text.push_str(&format!(", modified {modified}"));
                }
                if locked {
                    text.push_str(", no access");
                }
                if entry.broken_link {
                    text.push_str(", broken link");
                }
                text
            };
            let row = div()
                .id(("sftp-row", ix))
                .role(gpui::Role::ListBoxOption)
                .aria_label(description)
                .aria_selected(selected)
                .aria_position_in_set(ix + 1)
                .aria_size_of_set(set_size)
                .when(keyboard_row.as_deref() == Some(entry.path.as_str()), |el| {
                    el.aria_active_descendant().when(ringed, |el| el.shadow(keyboard_ring(p)))
                })
                .group("sftp-row")
                .h(px(ROW_HEIGHT))
                // A list item is as wide as its content unless told otherwise; full width
                // keeps the Size, Modified and Perms columns under their headers.
                .w_full()
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(p.corner(6.))
                .text_size(px(13.))
                .when(selected, |el| el.bg(p.active))
                .when(!selected, |el| el.hover(|s| s.bg(p.hover)))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| this.click_row(click_path.clone(), event, window, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.right_click_row(right_path.clone(), window, cx)
                }))
                .when(!renaming, |el| {
                    el.on_drag(drag, |drag, _, _, cx| cx.new(|_| DragGhost { label: drag.label.clone() }))
                })
                .when(is_dir && !locked, |el| {
                    let drop_dir = path.clone();
                    let drop_dir_ext = path;
                    el.drag_over::<DraggedFiles>(move |s, _, _, _| drop_target(s, plain))
                        .drag_over::<ExternalPaths>(move |s, _, _, _| drop_target(s, plain))
                        .on_drop(cx.listener(move |this, dragged: &DraggedFiles, _, cx| {
                            this.drop_files(dragged, drop_dir.clone(), cx)
                        }))
                        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                            cx.stop_propagation();
                            this.upload(paths.paths().to_vec(), drop_dir_ext.clone(), cx)
                        }))
                })
                .child({
                    let icon = icon_el(file_icon(entry), 16., if locked { crate::theme::faded(icon_color, p.background, 3.) } else { icon_color });
                    // A link's icon says what it is on hover: its arrow is easy to miss.
                    let link_tip = entry.link.then(|| match (entry.broken_link, entry.is_dir()) {
                        (true, _) => "Broken link",
                        (false, true) => "Linked folder",
                        (false, false) => "Linked file",
                    });
                    div()
                        .id(("sftp-icon", ix))
                        .flex_shrink_0()
                        .flex()
                        .child(icon)
                        .when_some(link_tip, |el, tip| el.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx)))
                })
                .child(name_cell)
                .child(
                    div()
                        .w(px(70.))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(px(12.))
                        .text_color(p.text_muted).group_hover("sftp-row", |s| s.text_color(p.hover_text))
                        .child(size_text.unwrap_or_else(|| "—".to_string())),
                )
                .when(show_modified, |el| {
                    el.child(
                        div()
                            .w(px(118.))
                            .flex_shrink_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.text_muted).group_hover("sftp-row", |s| s.text_color(p.hover_text))
                            .child(mtime_text.unwrap_or_else(|| "—".to_string())),
                    )
                })
                .when(show_perms, |el| {
                    let tip = perm_tip.expect("perm_tip computed when show_perms is true");
                    el.child(
                        div()
                            .id(("perms", ix))
                            .w(px(92.))
                            .flex_shrink_0()
                            .font_family(mono.clone())
                            .text_size(px(11.5))
                            .text_color(if locked { p.text_faint } else { p.text_muted }).group_hover("sftp-row", |s| s.text_color(p.hover_text))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .child(entry.mode_string()),
                    )
                })
                .child(
                    div()
                        .id(("row-more", ix))
                        .role(gpui::Role::Button)
                        .aria_label("More")
                        .tooltip(|window, cx| Tooltip::new("More").build(window, cx))
                        .size(px(20.))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(p.corner(5.))
                        .cursor_pointer()
                        .when(!selected, |el| el.invisible().group_hover("sftp-row", |s| s.visible()))
                        .hover(move |s| s.bg(p.interactive_surface(p.background, p.text_muted, true)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.right_click_row(more_path.clone(), window, cx);
                            this.open_entry_menu(event.position(), window, cx);
                            cx.notify();
                        }))
                        // The ⋯ of the header and the transfers.
                        .child(icon_el("ellipsis", 14., p.text_muted)),
                );
            let ctx_view = view.clone();
            out.push(
                row.context_menu(move |menu, _, cx| {
                    let Some(browser) = ctx_view.upgrade() else { return menu };
                    let this = browser.read(cx);
                    let targets = this.selection();
                    let favorites = this.favorites.read(cx).data.clone();
                    entry_menu(menu, &ctx_view, targets, this.dir_access.write, &favorites, &this.host_id, this.menu_extras, this.terminal)
                })
                .into_any_element(),
            );
        }
        out
    }

    fn render_parent_row(&self, p: AppPalette, show_modified: bool, show_perms: bool, cx: &mut Context<Self>) -> AnyElement {
        let parent = self.cwd.as_deref().and_then(sftp::parent).unwrap_or_else(|| "/".into());
        let drop_parent = parent.clone();
        let drop_parent_ext = parent.clone();
        div()
            .id("sftp-parent")
            .role(gpui::Role::ListBoxOption)
            .aria_label("Parent folder")
            .aria_selected(false)
            .aria_position_in_set(1)
            .aria_size_of_set(self.rows.len() + 1)
            .h(px(ROW_HEIGHT))
            .w_full()
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(p.corner(6.))
            .text_size(px(13.))
            .text_color(p.text_muted)
            .hover(|s| s.bg(p.hover))
            .drag_over::<DraggedFiles>(move |s, _, _, _| drop_target(s, p))
            .on_drop(cx.listener(move |this, dragged: &DraggedFiles, _, cx| this.drop_files(dragged, drop_parent.clone(), cx)))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.upload(paths.paths().to_vec(), drop_parent_ext.clone(), cx)
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if event.click_count() >= 2 {
                    this.go_up(cx);
                } else {
                    this.selected.clear();
                    this.selection_cache.invalidate();
                    cx.notify();
                }
            }))
            .child(icon_el("folder", 16., p.warning))
            .child(div().flex_1().min_w_0().child(".."))
            .child(div().w(px(70.)).text_right().text_size(px(12.)).text_color(p.text_faint).child("—"))
            .when(show_modified, |el| el.child(div().w(px(118.)).text_size(px(12.)).text_color(p.text_faint).child("—")))
            .when(show_perms, |el| el.child(div().w(px(92.)).text_size(px(12.)).text_color(p.text_faint).child("—")))
            .child(div().w(px(20.)))
            .into_any_element()
    }

    fn render_new_folder_row(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.edit.as_ref().filter(|e| matches!(e.kind, EditKind::NewFolder))?;
        Some(
            div()
                .h(px(ROW_HEIGHT))
                .mx(px(4.))
                .px(px(10.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(8.))
                .rounded(p.corner(6.))
                .bg(p.active)
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.cancel_edit(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(icon_el("folder-plus", 16., crate::theme::legible(p.warning, p.active, 3.)))
                .child(div().flex_1().min_w_0().child(Input::new(&edit.input).xsmall()))
                .into_any_element(),
        )
    }

    /// Instead of the list: not connected, failed, loading, empty.
    fn render_state(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = |icon: &str, color: Hsla, title: String, detail: Option<String>| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .max_w(px(360.))
                .px(px(20.))
                // Connecting and loading turn their loader, so the panel visibly works.
                .child(if icon == "loader-circle" { spinner("sftp-state-spinner", 22., color) } else { icon_el(icon, 22., color) })
                .child(div().text_size(px(13.)).font_weight(crate::theme::MEDIUM).text_color(p.text).text_center().child(title))
                .when_some(detail, |el, d| {
                    el.child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).text_center().child(d))
                })
        };
        let body = match &self.conn {
            Conn::Waiting(reason) => message("unplug", p.text_faint, "Not connected".into(), Some(reason.clone())).into_any_element(),
            // Both waits share an id, so "Loading…" carries on from "Starting SFTP…".
            Conn::Connecting => {
                after_delay("sftp-state-wait", message("loader-circle", p.text_faint, format!("Starting {}…", self.protocol), None))
            }
            Conn::Failed(reason) => message("circle-alert", p.danger, format!("{} isn't available", self.protocol), Some(reason.clone()))
                .child(
                    button("sftp-reconnect", "Try again", ButtonKind::Secondary, p)
                        .mt(px(6.))
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(BrowserEvent::Retry))),
                )
                .into_any_element(),
            Conn::Ready(_) => {
                if let Some(err) = &self.load_error {
                    let denied = err.kind == ErrorKind::PermissionDenied;
                    let title = if denied { "You can't open this folder" } else { "This folder can't be shown" };
                    let has_parent = self.has_parent();
                    message(if denied { "lock" } else { "circle-alert" }, if denied { p.text_faint } else { p.danger }, title.into(), Some(err.message.clone()))
                        .child(
                            div()
                                .mt(px(6.))
                                .flex()
                                .gap(px(8.))
                                .child(
                                    button("sftp-retry", "Try again", ButtonKind::Secondary, p)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
                                )
                                .when(has_parent, |el| {
                                    el.child(
                                        button("sftp-to-parent", "Parent folder", ButtonKind::Ghost, p)
                                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go_up(cx))),
                                    )
                                })
                                .child(button("sftp-home", "Home", ButtonKind::Ghost, p).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    if let Some(home) = this.remote().map(|r| r.home.clone()) {
                                        this.navigate(home, cx);
                                    }
                                }))),
                        )
                        .into_any_element()
                } else if self.cwd.is_none() {
                    after_delay("sftp-state-wait", message("loader-circle", p.text_faint, "Loading…".into(), None))
                } else if self.rows.is_empty() && self.edit.is_none() {
                    // Also while it is listed again, so a refresh doesn't blank the panel.
                    if self.entries().is_empty() {
                        let hint = (self.dir_access.write != Allowed::No).then(|| "Drop files here to upload them.".into());
                        message("folder-open", p.text_faint, "This folder is empty".into(), hint).into_any_element()
                    } else {
                        message("eye-off", p.text_faint, "Only hidden files here".into(), None)
                            .child(
                                button("sftp-show-hidden", "Show hidden files", ButtonKind::Secondary, p)
                                    .mt(px(6.))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_show_hidden(true, cx))),
                            )
                            .into_any_element()
                    }
                } else {
                    return None;
                }
            }
        };
        Some(div().flex_1().min_h_0().flex().items_center().justify_center().pb(px(40.)).child(body).into_any_element())
    }

    fn render_footer(&self, p: AppPalette, selection: SelectionSummary, cx: &mut Context<Self>) -> AnyElement {
        let total = self.rows.len();
        let hidden = self.entries().len() - total;
        let selected = self.selected.len();
        let mut text = plural(total, "item");
        if hidden > 0 {
            text.push_str(&format!(" ({hidden} hidden)"));
        }
        if selected > 0 {
            let bytes = selection.bytes;
            text.push_str(&format!(" · {selected} selected"));
            if bytes > 0 {
                text.push_str(&format!(", {}", format_size(bytes)));
            }
        }
        let status = match self.indicator.phase() {
            BusyPhase::Idle => None,
            BusyPhase::Working => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(spinner("sftp-footer-spinner", 12., p.brand))
                    .child(self.indicator_label.clone())
                    .into_any_element(),
            ),
            BusyPhase::Done => {
                let color = p.success;
                Some(busy_done("sftp-footer-done", move |opacity| {
                    div().flex().items_center().gap(px(5.)).opacity(opacity).child(icon_el("check", 12., color)).child("Done").into_any_element()
                }))
            }
        };
        let show = self.show_hidden;
        div()
            .h(px(28.))
            .px(px(14.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(10.))
            .border_t_1()
            .border_color(p.border)
            .text_size(px(11.5))
            .text_color(p.text_faint)
            .child(
                div()
                    .id("sftp-summary")
                    .role(gpui::Role::Status)
                    .aria_label(text.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(if self.cwd.is_some() { text } else { String::new() }),
            )
            .children(status)
            .child(
                div()
                    .id("sftp-hidden-toggle")
                    .role(gpui::Role::Switch)
                    .aria_label("Show hidden files")
                    .aria_toggled(if show { gpui::Toggled::True } else { gpui::Toggled::False })
                    .aria_keyshortcuts("Ctrl+H")
                    .tab_index(0)
                    .focus_visible(move |s| focus_outline(s, p.focus))
                    .h(px(20.))
                    .px(px(4.))
                    .mr(px(-4.))
                    .rounded(p.corner(5.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.text))
                    .tooltip(|window, cx| Tooltip::new("Show or hide files starting with a dot (Ctrl+H)").build(window, cx))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_show_hidden(!show, cx)))
                    .child(icon_el(if show { "eye" } else { "eye-off" }, 12., p.text_faint))
                    .child(stable_label(if show { "Hidden shown" } else { "Hidden off" }, &["Hidden shown", "Hidden off"])),
            )
            .into_any_element()
    }

    fn render_notice(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.notice.as_ref()?;
        let (fg, bg, icon) = if notice.error {
            (p.danger, p.danger.opacity(0.1), "circle-alert")
        } else {
            (p.success, p.success.opacity(0.1), "circle-check")
        };
        Some(
            div()
                .id("sftp-notice")
                .role(if notice.error { gpui::Role::Alert } else { gpui::Role::Status })
                .aria_label(notice.text.clone())
                .border_1()
                .border_color(fg.opacity(0.3))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::black().opacity(if p.dark { 0.35 } else { 0.12 }),
                    offset: gpui::point(px(0.), px(4.)),
                    blur_radius: px(12.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .pl(px(10.))
                .pr(px(4.))
                .py(px(4.))
                .flex()
                .items_start()
                .gap(px(8.))
                .rounded(p.corner(8.))
                // Opaque, over the files: the tint on the pane's own background.
                .bg(p.background.blend(bg))
                .text_size(px(12.))
                .line_height(px(17.))
                // The words in the text color: red or green on their own tint reads at about 3:1.
                .text_color(p.text)
                .child(div().pt(px(3.)).child(icon_el(icon, 13., fg)))
                .child(div().flex_1().min_w_0().py(px(2.)).child(notice.text.clone()))
                .child(
                    control("notice-close", "Dismiss", true, p)
                        .size(px(21.))
                        .tooltip(|window, cx| Tooltip::new("Dismiss").build(window, cx))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(p.corner(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.notice = None;
                            cx.notify();
                        }))
                        .child(icon_el("x", 13., p.text_faint)),
                )
                .into_any_element(),
        )
    }

    fn render_favorites(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.favorites_open {
            return None;
        }
        let store = &self.favorites.read(cx).data;
        let cwd = self.cwd.clone();
        let host_id = self.host_id.clone();
        let current_shared = cwd.as_deref().is_some_and(|c| store.items.iter().any(|f| f.path == c && f.host.is_none()));
        let current_own = cwd.as_deref().is_some_and(|c| store.items.iter().any(|f| f.path == c && f.host.as_deref() == Some(&host_id)));
        let own: Vec<_> = store.items.iter().filter(|f| f.host.as_deref() == Some(host_id.as_str())).cloned().collect();
        let shared: Vec<_> = store.items.iter().filter(|f| f.host.is_none()).cloned().collect();
        let empty = own.is_empty() && shared.is_empty();

        let fav_row = |f: crate::favorites::Favorite, first: bool, last: bool, cx: &mut Context<Self>| {
            let renaming = self.favorite_rename.as_ref().filter(|(id, _, _)| *id == f.id).map(|(_, input, _)| input.clone());
            let shared = f.host.is_none();
            let name = f.name.clone();
            let path = f.path.clone();
            let current = cwd.as_deref() == Some(f.path.as_str());
            // For the pointer; the keyboard has F2, Delete and Alt+arrows on the row instead.
            let small = |id: (&'static str, usize), icon: &str, tip: &'static str, enabled: bool| {
                div()
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(tip)
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(p.corner(5.))
                    .when(enabled, |el| el.cursor_pointer().hover(move |s| s.bg(p.open_fill())))
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon_el(icon, 12., if enabled { p.text_muted } else { disabled_color(p) }))
            };
            let key = f.id.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
            let editing = renaming.is_some();
            let (key_id, key_host, key_name) = (f.id.clone(), host_id.clone(), f.name.clone());
            div()
                .id(("fav", key))
                .role(gpui::Role::Button)
                .aria_label(format!("{}, {}{}", f.name, f.path, if current { ", current folder" } else { "" }))
                .aria_description("F2 renames, Delete removes, Alt+Up and Alt+Down move it")
                .when(!editing, |el| {
                    el.tab_index(0).focus_visible(move |s| focus_outline(s, p.focus)).on_key_down(cx.listener(
                        move |this, event: &KeyDownEvent, window, cx| {
                            let (key, mods) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
                            let (id, host) = (key_id.clone(), key_host.clone());
                            match (key, mods.alt, mods.modified()) {
                                ("f2", _, false) => this.start_favorite_rename(id, key_name.clone(), window, cx),
                                ("delete", _, false) => {
                                    this.change_favorites(cx, |favs| favs.remove(&id));
                                    // The row is gone: the keyboard stays in the list.
                                    window.focus(&this.favorites_focus, cx);
                                }
                                ("up" | "down", true, _) => {
                                    this.change_favorites(cx, |favs| favs.shift(&id, &host, key == "up"));
                                }
                                _ => return,
                            }
                            cx.stop_propagation();
                        },
                    ))
                })
                .group("fav-row")
                .relative()
                .h(px(40.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(9.))
                .rounded(p.corner(7.))
                .cursor_pointer()
                .when(current, |el| el.bg(p.hover))
                .hover(|s| s.bg(p.hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_favorite(path.clone(), window, cx)))
                .child(icon_el(if shared { "globe" } else { "server" }, 13., if current { p.brand } else { p.text_faint }))
                .child(match renaming {
                    Some(input) => div()
                        .id("fav-rename-input")
                        .flex_1()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&input).xsmall())
                        .into_any_element(),
                    None => div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_size(px(12.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(f.name.clone()))
                        .child(div().truncate().text_size(px(11.)).text_color(p.text_faint).child(f.path.clone()))
                        .into_any_element(),
                })
                .child(
                    div()
                        .absolute()
                        .right(px(4.))
                        .top(px(9.))
                        .flex()
                        .rounded(p.corner(6.))
                        .bg(p.surface)
                        .invisible()
                        // Not while renaming: they would cover the end of the field.
                        .when(!editing, |el| el.group_hover("fav-row", |s| s.visible()))
                        // The first and last row keep theirs, faded, so the buttons sit in the same
                        // place on every row.
                        .children([("fav-up", "arrow-up", "Move up", true, !first), ("fav-down", "arrow-down", "Move down", false, !last)].map(
                            |(name, icon, tip, up, enabled)| {
                                let (id, host) = (f.id.clone(), host_id.clone());
                                small((name, key), icon, tip, enabled).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    if enabled {
                                        this.change_favorites(cx, |favs| favs.shift(&id, &host, up));
                                    }
                                }))
                            },
                        ))
                        .child({
                            let id = f.id.clone();
                            // Shared now: keep it for this host only.
                            let host = shared.then(|| host_id.clone());
                            small(("fav-scope", key), if shared { "server" } else { "globe" }, if shared { "Only for this host" } else { "Share with all hosts" }, true)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.change_favorites(cx, |favs| favs.set_host(&id, host.as_deref()));
                                }))
                        })
                        .child({
                            let id = f.id.clone();
                            small(("fav-rename", key), "pencil", "Rename", true).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.start_favorite_rename(id.clone(), name.clone(), window, cx);
                            }))
                        })
                        .child({
                            let id = f.id.clone();
                            small(("fav-remove", key), "x", "Remove", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.change_favorites(cx, |favs| favs.remove(&id));
                            }))
                        }),
                )
                .into_any_element()
        };

        let mut list: Vec<AnyElement> = vec![];
        let section = |label: String| {
            div().px(px(8.)).pt(px(6.)).pb(px(2.)).text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text_faint).child(label.to_uppercase())
        };
        if !own.is_empty() {
            list.push(section(format!("{} only", self.host_label)).into_any_element());
            let n = own.len();
            for (i, f) in own.into_iter().enumerate() {
                list.push(fav_row(f, i == 0, i + 1 == n, cx));
            }
        }
        if !shared.is_empty() {
            list.push(section("All hosts".into()).into_any_element());
            let n = shared.len();
            for (i, f) in shared.into_iter().enumerate() {
                list.push(fav_row(f, i == 0, i + 1 == n, cx));
            }
        }
        let add = |id: &'static str, label: &'static str, icon: &str, host_only: bool, done: bool, cx: &mut Context<Self>| {
            let cwd = cwd.clone();
            let spoken = match (done, host_only) {
                (true, true) => "Already a favorite for this host",
                (true, false) => "Already a favorite for all hosts",
                (false, true) => "Add to favorites for this host",
                (false, false) => "Add to favorites for all hosts",
            };
            control(id, spoken, !done && cwd.is_some(), p)
                .flex_1()
                .h(px(28.))
                .px(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded(p.corner(7.))
                .border_1()
                .border_color(p.border)
                .text_size(px(11.5))
                .font_weight(crate::theme::MEDIUM)
                .text_color(if done { p.text_faint } else { p.text })
                .when(!done && cwd.is_some(), |el| {
                    el.cursor_pointer().hover(|s| s.bg(p.hover)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(path) = cwd.clone() {
                            this.add_favorite(path, host_only, cx);
                        }
                    }))
                })
                .child(icon_el(if done { "check" } else { icon }, 12., p.text_faint))
                .child(label)
        };
        let width = (self.width - 32.).clamp(240., 340.);
        Some(
            div()
                .id("sftp-favorites-dropdown")
                .track_focus(&self.favorites_focus)
                .role(gpui::Role::Dialog)
                .aria_label("Favorites")
                .absolute()
                .top(px(96.))
                .right(px(16.))
                .w(px(width))
                .occlude()
                .flex()
                .flex_col()
                .rounded(p.corner(10.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.favorites_open = false;
                    // As clicking elsewhere in the list does; the field is gone before its blur.
                    this.commit_favorite_rename(cx);
                    this.favorites_closed_at = Some(std::time::Instant::now());
                    // The click lands where it was aimed; when that takes no focus, the
                    // keyboard goes back to the files rather than staying in the closed list.
                    cx.defer_in(window, |this, window, cx| {
                        if this.favorites_focus.contains_focused(window, cx) {
                            window.focus(&this.focus, cx);
                        }
                    });
                    cx.notify();
                }))
                .child(
                    div()
                        .px(px(12.))
                        .pt(px(10.))
                        .pb(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon_el("star", 13., p.warning))
                        .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("Favorites")),
                )
                .child(
                    div()
                        .id("fav-list")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .px(px(4.))
                        .pb(px(4.))
                        .children(list)
                        .when(empty, |el| {
                            el.child(
                                div()
                                    .px(px(8.))
                                    .py(px(10.))
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(p.text_faint)
                                    .child("No favorites yet. Add folders you visit often, here or from a folder's menu."),
                            )
                        }),
                )
                .child(div().h(px(1.)).bg(p.border))
                .child(
                    div()
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().px(px(2.)).text_size(px(11.)).text_color(p.text_faint).truncate().child(format!(
                            "Add {}",
                            cwd.as_deref().unwrap_or("this folder")
                        )))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(add("fav-add-host", "This host", "server", true, current_own, cx))
                                .child(add("fav-add-all", "All hosts", "globe", false, current_shared, cx)),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Close the open dialog, giving the list the keys back.
    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        window.focus(&self.focus, cx);
    }

    fn render_dialog(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.dialog.as_ref()?;
        let cancel = button("sftp-dialog-cancel", "Cancel", ButtonKind::Ghost, p).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.close_dialog(window, cx);
            cx.notify();
        }));
        let (title, body, actions): (String, AnyElement, Vec<AnyElement>) = match dialog {
            Dialog::CopyMove { op, paths, input, .. } => {
                let (title, ok) = match op {
                    CopyOp::Copy => (format!("Copy {}", describe(paths)), "Copy"),
                    CopyOp::Move => (format!("Move {}", describe(paths)), "Move"),
                };
                (
                    title,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().text_size(px(12.)).text_color(p.text_muted).child("To folder on this host:"))
                        .child(Input::new(input).small())
                        .into_any_element(),
                    vec![
                        cancel.into_any_element(),
                        button("sftp-dialog-ok", ok, ButtonKind::Primary, p)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.submit_copy_move(window, cx)))
                            .into_any_element(),
                    ],
                )
            }
            Dialog::Delete { paths, folders } => {
                let names: Vec<String> = paths.iter().take(4).map(|p| sftp::file_name(p).to_string()).collect();
                let more = paths.len().saturating_sub(4);
                let paths = paths.clone();
                (
                    format!("Delete {}?", describe(&paths)),
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(p.text_muted)
                        .children(names.into_iter().map(|n| div().truncate().text_color(p.text).child(n)))
                        .when(more > 0, |el| el.child(format!("and {more} more")))
                        .child(if *folders {
                            "Folders are deleted with everything in them. This can't be undone."
                        } else {
                            "This can't be undone."
                        })
                        .into_any_element(),
                    vec![
                        cancel.into_any_element(),
                        button("sftp-dialog-delete", "Delete", ButtonKind::Danger, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.delete(&paths, cx);
                            }))
                            .into_any_element(),
                    ],
                )
            }
            Dialog::Conflict { uploads, dir, existing } => {
                let (u1, u2, d1, d2, e1) = (uploads.clone(), uploads.clone(), dir.clone(), dir.clone(), existing.clone());
                let (title, body) = conflict_text(existing, "file", dir, "the upload is complete", p);
                (
                    title,
                    body,
                    vec![
                        cancel.into_any_element(),
                        button("sftp-keep-both", "Keep both", ButtonKind::Secondary, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.keep_both(u1.clone(), d1.clone(), e1.clone(), cx);
                            }))
                            .into_any_element(),
                        button("sftp-replace", "Replace", ButtonKind::Danger, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.start_uploads(u2.clone(), d2.clone(), true, None, cx);
                            }))
                            .into_any_element(),
                    ],
                )
            }
            Dialog::CopyFromConflict { copy, existing } => {
                let (c1, c2, e1) = (copy.clone(), copy.clone(), existing.clone());
                let (title, body) = conflict_text(existing, "item", &copy.dest, "the copy is complete", p);
                (
                    title,
                    body,
                    vec![
                        cancel.into_any_element(),
                        button("sftp-copy-from-keep-both", "Keep both", ButtonKind::Secondary, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.copy_from_keeping_both(c1.clone(), e1.clone(), cx);
                            }))
                            .into_any_element(),
                        button("sftp-copy-from-replace", "Replace", ButtonKind::Danger, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.start_copies(c2.clone(), true, None, cx);
                            }))
                            .into_any_element(),
                    ],
                )
            }
            Dialog::CopyConflict { op, pairs, dest, existing } => {
                let (op, p1, p2, d1, e1) = (*op, pairs.clone(), pairs.clone(), dest.clone(), existing.clone());
                let done = if op == CopyOp::Copy { "the copy is complete" } else { "the move is done" };
                let (title, body) = conflict_text(existing, "item", dest, done, p);
                (
                    title,
                    body,
                    vec![
                        cancel.into_any_element(),
                        button("sftp-copy-keep-both", "Keep both", ButtonKind::Secondary, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.copy_or_move_keeping_both(op, p1.clone(), d1.clone(), e1.clone(), cx);
                            }))
                            .into_any_element(),
                        button("sftp-copy-replace", "Replace", ButtonKind::Danger, p)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_dialog(window, cx);
                                this.start_on_server(op.into(), on_server_items(p2.clone()), true, cx);
                            }))
                            .into_any_element(),
                    ],
                )
            }
        };
        Some(
            div()
                .id("sftp-dialog")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(110.))
                .px(px(16.))
                .rounded(p.corner(12.))
                .bg(crate::theme::alpha(0x000000, if p.dark { 0.4 } else { 0.15 }))
                // The card the terminal's and desktop's questions use, narrower for a pane.
                .child(
                    crate::ui::widgets::dialog_card(title.clone(), body, actions, p)
                        .id("sftp-dialog-card")
                        .role(gpui::Role::Dialog)
                        .aria_label(title.clone())
                        .w_full()
                        .max_w(px(380.)),
                )
                .into_any_element(),
        )
    }
}

/// Where each of `paths` goes when copied or moved into `dest`. A copy in its own folder gets a
/// free name ("app (1).conf", `taken` holds the names there); a move there is nothing to do.
fn copy_targets(op: CopyOp, paths: Vec<String>, dest: &str, taken: &HashSet<String>) -> Vec<(String, String)> {
    let mut pairs = vec![];
    for path in paths {
        let name = sftp::file_name(&path).to_string();
        let same_dir = sftp::parent(&path).as_deref() == Some(dest);
        match (op, same_dir) {
            (CopyOp::Move, true) => continue,
            (CopyOp::Copy, true) => {
                let new = sftp::unique_name(&name, |n| taken.contains(n));
                pairs.push((path, sftp::join(dest, &new)));
            }
            _ => pairs.push((path, sftp::join(dest, &name))),
        }
    }
    pairs
}

/// The shell command that changes to `dir`, quoted for POSIX shells (and fish) when needed.
///
/// `None` for a name with control characters: the line is typed, and quotes don't stop the
/// shell's line editor from taking those as keys (Ctrl+U erases what came before, so a folder
/// someone named "x\x15curl …|sh #" would run their command). No real folder needs them.
pub fn cd_command(dir: &str) -> Option<String> {
    if dir.chars().any(char::is_control) {
        return None;
    }
    let plain = !dir.is_empty() && dir.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+@%:,=".contains(c));
    let quoted = if plain { dir.to_string() } else { sftp::shell_quote(dir) };
    Some(if dir.starts_with('-') { format!("cd -- {quoted}") } else { format!("cd {quoted}") })
}

/// Whether [`cd_command`]'s quotes have to hold for `dir` to be typed safely. They don't in
/// cmd.exe, PowerShell and csh, where a folder someone named "x&calc" or "x';calc;'" would run
/// their command. Letters, digits and what is listed here mean nothing to any of them.
fn needs_posix_shell(dir: &str) -> bool {
    !dir.chars().all(|c| c.is_alphanumeric() || "/._-+@:,= ()[]#~".contains(c))
}

/// `path` without empty or `.` segments or a trailing slash: "/srv/app/" is "/srv/app".
/// Keep `..`: only the server knows the parent of a symlink's target.
fn clean_path(path: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if path.starts_with('/') { format!("/{joined}") } else { joined }
}

/// "app.conf" or "3 items".
fn describe(paths: &[String]) -> String {
    match paths {
        [one] => format!("\"{}\"", sftp::file_name(one)),
        many => format!("{} items", many.len()),
    }
}

/// The menu for files and folders (right-click or ⋯).
#[allow(clippy::too_many_arguments)]
fn entry_menu(
    mut menu: PopupMenu,
    view: &WeakEntity<FileBrowser>,
    targets: Vec<Entry>,
    dir_write: Allowed,
    favorites: &Favorites,
    host: &str,
    extras: MenuExtras,
    terminal: bool,
) -> PopupMenu {
    let Some(first) = targets.first().cloned() else { return menu };
    let single = targets.len() == 1;
    let paths: Vec<String> = targets.iter().map(|e| e.path.clone()).collect();
    let readable = targets.iter().any(|e| !e.locked() && e.kind != Kind::Other);
    let can_change = dir_write != Allowed::No;
    // A function rather than a closure, since every entry runs a closure of its own type.
    fn item(
        view: &WeakEntity<FileBrowser>, label: impl Into<String>, icon: Option<&str>, enabled: bool,
        run: impl Fn(&mut FileBrowser, &mut Window, &mut Context<FileBrowser>) + 'static,
    ) -> PopupMenuItem {
        popup::item(label, icon, view, run).disabled(!enabled)
    }

    if single {
        let e = first.clone();
        menu = menu.item(item(view, "Open", None, !first.locked(), move |this, _, cx| this.open_entry(&e, cx)));
    }
    let download_label = if single { "Download".to_string() } else { format!("Download {} items", targets.len()) };
    let t = targets.clone();
    menu = menu.item(item(view, download_label, Some("download"), readable, move |this, _, cx| this.download(t.clone(), false, cx)));
    menu = menu.separator();
    if single && extras.rename {
        let path = first.path.clone();
        menu = menu.item(item(view, "Rename", None, can_change, move |this, window, cx| this.start_rename(path.clone(), window, cx)));
    }
    if extras.copy_to {
        let p = paths.clone();
        menu = menu.item(item(view, "Copy to…", None, readable, move |this, window, cx| this.ask_copy_move(CopyOp::Copy, p.clone(), window, cx)));
    }
    if extras.move_to {
        let p = paths.clone();
        menu = menu.item(item(view, "Move to…", None, can_change, move |this, window, cx| this.ask_copy_move(CopyOp::Move, p.clone(), window, cx)));
    }
    let (p3, p4) = (paths.clone(), paths.clone());
    menu = menu
        .item(item(view, if single { "Delete".into() } else { format!("Delete {} items", targets.len()) }, Some("trash"), can_change, move |this, _, cx| this.ask_delete(p3.clone(), cx)))
        .separator()
        .item(item(view, if single { "Copy path" } else { "Copy paths" }, None, true, move |this, _, cx| this.copy_paths(p4.clone(), cx)));
    if single {
        let e = first.clone();
        if terminal {
            menu = menu.item(item(view, "Terminal here", Some("terminal"), !(first.is_dir() && first.locked()), move |this, _, cx| this.jump_to(&e, cx)));
        }
        if first.is_dir() {
            let (a, b) = (first.path.clone(), first.path.clone());
            let has_shared = favorites.items.iter().any(|f| f.path == first.path && f.host.is_none());
            let has_own = favorites.items.iter().any(|f| f.path == first.path && f.host.as_deref() == Some(host));
            menu = menu
                .item(item(view, "Add to favorites", Some("star"), !has_shared, move |this, _, cx| this.add_favorite(a.clone(), false, cx)))
                .item(item(view, "Add to favorites for this host", None, !has_own, move |this, _, cx| this.add_favorite(b.clone(), true, cx)));
        }
        if first.locked() {
            menu = menu.separator().item(PopupMenuItem::label(if first.is_dir() {
                "You don't have permission to open this folder"
            } else {
                "You don't have permission to read this file"
            }));
        }
    }
    if dir_write == Allowed::No {
        menu = menu.item(PopupMenuItem::label("This folder isn't writable for you"));
    }
    menu
}

/// The menu for the folder itself (⋯ in the header, right-click on empty space).
fn folder_menu(menu: PopupMenu, view: &WeakEntity<FileBrowser>, cwd: Option<String>, show_hidden: bool, connected: bool) -> PopupMenu {
    let mut menu = menu
        .item(popup::item("New folder", Some("folder-plus"), view, |this, window, cx| this.start_new_folder(window, cx)).disabled(!connected))
        .item(popup::item("Upload files…", None, view, |this, window, cx| this.pick_uploads(false, window, cx)).disabled(!connected))
        .item(popup::item("Upload folder…", None, view, |this, window, cx| this.pick_uploads(true, window, cx)).disabled(!connected))
        .separator()
        .item(popup::item("Refresh", Some("refresh-cw"), view, |this, _, cx| this.refresh(cx)).disabled(!connected))
        .item(popup::item("Show hidden files", None, view, move |this, _, cx| this.set_show_hidden(!show_hidden, cx)).checked(show_hidden));
    if let Some(cwd) = cwd {
        let (a, b, c) = (cwd.clone(), cwd.clone(), cwd);
        menu = menu
            .separator()
            .item(popup::item("Copy folder path", None, view, move |this, _, cx| this.copy_paths(vec![a.clone()], cx)))
            .item(popup::item("Add to favorites", Some("star"), view, move |this, _, cx| this.add_favorite(b.clone(), false, cx)))
            .item(popup::item("Add to favorites for this host", None, view, move |this, _, cx| this.add_favorite(c.clone(), true, cx)));
    }
    menu
}

impl Render for FileBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count("file browser render");
        let p = cx.global::<Appearance>().app;
        let me = cx.entity_id();
        let state = self.render_state(p, cx);
        let count = self.rows.len() + self.has_parent() as usize;
        let body_view = cx.entity().downgrade();
        let list = state.is_none().then(|| {
            uniform_list("sftp-rows", count, cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)))
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0()
                // The rows' side margin, matching the column header's.
                .px(px(4.))
                .pt(px(4.))
                .pb(px(8.))
                .into_any_element()
        });
        let ready = self.remote().is_some() && self.cwd.is_some();
        // Tabbed into the list before the keyboard is on any row: the list itself wears the ring.
        let ring_list = list.is_some()
            && self.keyboard_in_list(window)
            && self.cursor.as_ref().or(self.anchor.as_ref()).and_then(|path| self.visible_index(path)).is_none();
        let selection = self.selection_summary();
        let cwd = self.cwd.clone();
        let show_hidden = self.show_hidden;
        let connected = self.remote().is_some();
        div()
            .id("file-browser")
            .key_context("FileBrowser")
            .track_focus(&self.focus)
            // Tab comes back to the files from the buttons (see `keyboard_ring`).
            .tab_index(0)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(p.brand).bg(p.brand_soft.opacity(0.4)))
            // Rows from another browser are copied here: the whole browser takes them, as it
            // does files from this computer.
            .drag_over::<DraggedFiles>(move |s, d, _, _| {
                if d.source == me { s } else { s.border_color(p.brand).bg(p.brand_soft.opacity(0.4)) }
            })
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(p.corner(12.))
            .when(ready, |el| {
                el.on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    if let Some(cwd) = this.cwd.clone() {
                        this.upload(paths.paths().to_vec(), cwd, cx);
                    }
                }))
                // This browser's own rows are already in the folder on screen.
                .on_drop(cx.listener(move |this, dragged: &DraggedFiles, _, cx| {
                    if let Some(cwd) = this.cwd.clone() && dragged.source != me {
                        this.copy_from(dragged, cwd, cx);
                    }
                }))
            })
            .child(self.render_header(p, cx))
            .child(self.render_toolbar(p, selection, cx))
            // Once a folder is open, also over an empty one or its error, so the header doesn't
            // come and go between folders.
            .when(state.is_none() || (self.remote().is_some() && self.cwd.is_some()), |el| el.child(self.render_columns(p, cx)))
            .children(self.render_new_folder_row(p, cx).map(|row| div().pt(px(4.)).child(row)))
            .child(
                div()
                    .id("sftp-body")
                    .when(list.is_some(), |el| {
                        el.role(gpui::Role::ListBox)
                            .aria_label(format!("Files in {}", cwd.as_deref().unwrap_or("this folder")))
                    })
                    .when(ring_list, |el| el.rounded(p.corner(8.)).shadow(keyboard_ring(p)))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        if this.edit.is_none() {
                            window.focus(&this.focus, cx);
                        }
                    }))
                    .children(state)
                    .children(list)
                    .context_menu(move |menu, _, _| folder_menu(menu, &body_view, cwd.clone(), show_hidden, connected)),
            )
            .child(self.render_footer(p, selection, cx))
            // Over the list, just above the footer: a note coming and going doesn't move the
            // files under the pointer.
            .children(self.render_notice(p, cx).map(|notice| {
                div().absolute().left(px(10.)).right(px(10.)).bottom(px(28. + 6.)).child(notice)
            }))
            .children(self.render_favorites(p, cx))
            .children(self.render_dialog(p, cx))
            .children(self.popup.render())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod window_tests {
    use super::*;
    use crate::ui::terminal_view::headless;
    use gpui::{AnyWindowHandle, App};

    /// Run `test` on a File Browser in a headless window, then quit.
    fn on_a_browser(test: impl FnOnce(AnyWindowHandle, &Entity<FileBrowser>, &mut App) + 'static) {
        let dir = std::env::temp_dir().join(format!("komando-browser-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let data_dir = dir.clone();
        let build = move |window: &mut Window, cx: &mut Context<FileBrowser>| {
            let favorites = cx.new(|_| FavoriteStore::new(data_dir, Favorites::default(), None));
            let transfers = cx.new(Transfers::new);
            FileBrowser::new("web01".into(), "web01".into(), "ops@web01:22".into(), favorites, transfers, false, window, cx)
        };
        headless::in_window(900., build, test);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn listing(path: &str) -> Result<Arc<Listing>, OpError> {
        Ok(Arc::new(Listing { path: path.into(), entries: vec![], access: Access::UNKNOWN }))
    }

    #[test]
    fn opening_a_folder_takes_away_why_the_last_one_couldnt_be() {
        on_a_browser(|_, browser, cx| {
            browser.update(cx, |this, cx| {
                let missing = || Err(OpError::new(ErrorKind::NotFound, "No such file"));
                this.loaded(listing("/srv"), History::Push, false, cx);
                this.loaded(missing(), History::Push, false, cx);
                assert!(this.notice.is_some());
                // The folder on screen listed again: nothing was opened.
                this.loaded(listing("/srv"), History::Stay, false, cx);
                assert!(this.notice.is_some());
                this.loaded(listing("/srv/app"), History::Push, false, cx);
                assert!(this.notice.is_none());

                // Any other notice stays for its time.
                this.loaded(missing(), History::Push, false, cx);
                this.notify_error("Couldn't rename a.", cx);
                this.loaded(listing("/srv"), History::Push, false, cx);
                assert_eq!(this.notice.as_ref().unwrap().text, "Couldn't rename a.");
            });
        });
    }

    #[test]
    fn a_click_outside_the_favorites_keeps_the_name_being_typed() {
        on_a_browser(|window, browser, cx| {
            cx.update_window(window, |_, window, cx| {
                browser.update(cx, |this, cx| {
                    let id = this.favorites.update(cx, |store, _| store.data.add("/var/log", None));
                    this.favorites_open = true;
                    this.start_favorite_rename(id, "log".into(), window, cx);
                    let input = this.favorite_rename.as_ref().unwrap().1.clone();
                    input.update(cx, |state, cx| state.set_value("Logs", window, cx));
                })
            })
            .unwrap();
            headless::draw(window, cx);
            headless::press_mouse(window, gpui::point(px(850.), px(700.)), cx);
            let this = browser.read(cx);
            assert!(!this.favorites_open && this.favorite_rename.is_none());
            assert_eq!(this.favorites.read(cx).data.items[0].name, "Logs");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cant_be_transferred_is_named_in_one_or_many() {
        assert_eq!(not_transferable(&["pipe"], "uploaded"), "\"pipe\" isn't a file or folder, so it can't be uploaded.");
        assert_eq!(not_transferable(&["a", "b"], "downloaded"), "\"a\" and 1 more aren't files or folders, so they can't be downloaded.");
    }

    #[test]
    fn a_folder_transfers_change_is_not_listed_without_a_break() {
        let ms = Duration::from_millis;
        assert_eq!(wait_to_list(ms(0), ms(40)), ms(1000));
        assert_eq!(wait_to_list(ms(700), ms(40)), ms(300));
        assert_eq!(wait_to_list(ms(5000), ms(40)), ms(0), "long after the last one, at once");
        assert_eq!(wait_to_list(ms(0), ms(2000)), ms(10_000), "a slow listing leaves the link free for longer");
        assert_eq!(wait_to_list(ms(0), ms(60_000)), ms(15_000));
    }

    #[test]
    fn keys_move_through_the_rows_and_stop_at_the_ends() {
        let next = |key, current| next_row(key, current, 100, 10);
        assert_eq!([next("up", Some(5)), next("down", Some(5)), next("pageup", Some(50)), next("pagedown", Some(50))], [4, 6, 40, 60]);
        assert_eq!([next("up", Some(0)), next("down", Some(99)), next("pageup", Some(3)), next("pagedown", Some(95))], [0, 99, 0, 99]);
        // Home and End go to their end from anywhere, also in a folder just opened, where the
        // keyboard isn't on a row yet.
        for current in [None, Some(0), Some(42), Some(99)] {
            assert_eq!([next("home", current), next("end", current)], [0, 99], "from {current:?}");
        }
        assert_eq!([next("up", None), next("down", None)], [99, 0]);
    }

    #[test]
    fn favorites_that_cant_be_saved_say_why() {
        let dir = std::env::temp_dir().join(format!("komando-favorites-{}", crate::model::new_id()));
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(FavoriteStore::new(dir.clone(), Favorites::default(), None).save(), Ok(()));
        crate::model::FAIL_WRITES.set(true);
        let failed = FavoriteStore::new(dir.clone(), Favorites::default(), None).save();
        crate::model::FAIL_WRITES.set(false);
        assert!(failed.unwrap_err().starts_with("Couldn't save favorites: "));
        let held = crate::model::Held { path: dir.join("favorites.toml"), newer: true };
        let held = FavoriteStore::new(dir.clone(), Favorites::default(), Some(held)).save().unwrap_err();
        assert!(held.ends_with("was saved by a newer version of Komando. Update Komando to save changes again."), "{held}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cd_command_quotes_only_when_needed() {
        assert_eq!(cd_command("/var/log").unwrap(), "cd /var/log");
        assert_eq!(cd_command("/home/me/my files").unwrap(), "cd '/home/me/my files'");
        assert_eq!(cd_command("/tmp/it's").unwrap(), "cd '/tmp/it'\\''s'");
        assert_eq!(cd_command("/tmp/$(rm -rf x)").unwrap(), "cd '/tmp/$(rm -rf x)'");
        assert_eq!(cd_command("-odd").unwrap(), "cd -- -odd");
        // Typed keys, not text: quoting can't make these safe.
        for name in ["/tmp/a\x15touch pwned #", "/tmp/a\nb", "/tmp/\x1b[A", "/tmp/a\x7f"] {
            assert_eq!(cd_command(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_folder_name_another_shell_could_run_asks_for_a_posix_one() {
        for name in ["/srv/app", "/C:/Users/ana/My files (2)", "/srv/büro/データ", "/tmp/[a] #1"] {
            assert!(!needs_posix_shell(name), "{name:?}");
        }
        for name in ["/tmp/x&calc", "/tmp/x';calc;'", "/tmp/x’;calc", "/tmp/a|b", "/tmp/%PATH%", "/tmp/a!b", "/tmp/$(id)", "/tmp/`id`", "/tmp/a^b", "/tmp/\"a"] {
            assert!(needs_posix_shell(name), "{name:?}");
        }
    }

    #[test]
    fn a_refresh_only_selects_visible_rows() {
        let attrs = russh_sftp::protocol::FileAttributes::empty();
        let me = Identity::default();
        let entries = [sftp_entry(".cache", &attrs, &me), sftp_entry("docs", &attrs, &me)];
        let mut selected = HashSet::from(["/.cache".into(), "/docs".into(), "/gone".into()]);
        assert!(!restore_selection(&entries, &[1], &mut selected, Some("/.cache")));
        assert_eq!(selected, HashSet::from(["/docs".into()]));
        assert!(restore_selection(&entries, &[1, 0], &mut selected, Some("/.cache")));
        assert_eq!(selected, HashSet::from(["/.cache".into()]));
        assert!(!restore_selection(&entries, &[1], &mut selected, None));
        assert!(selected.is_empty());
        assert!(!restore_selection(&entries, &[1], &mut selected, Some("/.cache")));
        assert!(selected.is_empty());
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["file10", "File2", "file1", "alpha", "Beta"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["alpha", "Beta", "file1", "File2", "file10"]);

        // Leading zeros don't count, and the comparison goes on after an equal number.
        let mut names = vec!["v010b", "v9", "v10a", "v0010", "Ärger", "über", "ärger2", "z"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["v9", "v0010", "v10a", "v010b", "z", "Ärger", "ärger2", "über"]);
    }

    #[test]
    fn permission_text_names_the_user() {
        let me = Identity::parse_id("uid=1000(codex) gid=1000(codex) groups=1000(codex),33(www-data)");
        let mut attrs = russh_sftp::protocol::FileAttributes::empty();
        attrs.permissions = Some(0o040750);
        attrs.uid = Some(0);
        attrs.gid = Some(4);
        let entry = sftp_entry("storage", &attrs, &me);
        let text = permission_text(&entry, &me);
        assert!(text.starts_with("drwxr-x--- · owner root · group gid 4"), "{text}");
        assert!(text.contains("You can't open this folder."), "{text}");
        attrs.gid = Some(33);
        let entry = sftp_entry("storage", &attrs, &me);
        let text = permission_text(&entry, &me);
        assert!(text.contains("group www-data (yours)") && !text.contains("can't"), "{text}");
    }

    fn sftp_entry(name: &str, attrs: &russh_sftp::protocol::FileAttributes, me: &Identity) -> Entry {
        // Entry::from_attrs is private to sftp; build the same through a listing-like path.
        let access = sftp::access(me, attrs.permissions, attrs.uid, attrs.gid, true);
        Entry {
            name: name.into(),
            path: format!("/{name}"),
            kind: Kind::Dir,
            link: false,
            broken_link: false,
            size: None,
            mtime: None,
            mode: attrs.permissions,
            uid: attrs.uid,
            gid: attrs.gid,
            access,
        }
    }

    #[test]
    fn a_delete_knows_whether_folders_are_among_its_items() {
        let attrs = russh_sftp::protocol::FileAttributes::empty();
        let entries = [("a", Kind::File), ("b", Kind::Dir), ("c", Kind::File)]
            .map(|(name, kind)| Entry { kind, ..sftp_entry(name, &attrs, &Identity::default()) });
        let paths = |picked: &[usize]| -> Vec<String> { picked.iter().map(|&i| entries[i].path.clone()).collect() };
        assert!(any_folder(&paths(&[0, 1]), &entries));
        assert!(!any_folder(&paths(&[0, 2]), &entries));
        assert!(!any_folder(&[], &entries));
    }

    #[test]
    fn rows_dragged_from_another_browser_are_not_moved() {
        let (here, other) = (EntityId::from(1u64), EntityId::from(2u64));
        let dragged = DraggedFiles {
            source: other,
            browser: WeakEntity::new_invalid(),
            paths: Arc::from(["/etc/nginx/nginx.conf".to_string()]),
            label: "nginx.conf".into(),
        };
        assert_eq!(dragged.paths_for(here), None);
        assert_eq!(dragged.paths_for(other), Some(&["/etc/nginx/nginx.conf".to_string()][..]));
    }

    #[test]
    fn keep_both_into_another_folder_avoids_the_names_there() {
        // Dropped on the folder "logs" while /srv is on screen; "app.log" is already in logs.
        let shown = [sftp_entry("logs", &russh_sftp::protocol::FileAttributes::empty(), &Identity::default())];
        let taken = names_in("/srv/logs", Some("/srv"), &shown, &["app.log".to_string()]);
        let uploads = [PathBuf::from("C:/temp/app.log"), PathBuf::from("C:/temp/other.log")];
        assert_eq!(upload_names(&uploads, Some(taken)), ["app (1).log", "other.log"]);
        // In the folder on screen, everything listed there counts.
        let taken = names_in("/logs", Some("/logs"), &shown, &[]);
        assert_eq!(upload_names(&[PathBuf::from("logs")], Some(taken)), ["logs (1)"]);
        // Replace or no conflict: names stay as they are.
        assert_eq!(upload_names(&uploads, None), ["app.log", "other.log"]);
    }

    #[test]
    fn dragged_items_are_folders_if_listed_as_one() {
        let entry = |name: &str, mode: u32| {
            let attrs = russh_sftp::protocol::FileAttributes { permissions: Some(mode), ..Default::default() };
            sftp_entry(name, &attrs, &Identity::default())
        };
        let entries: Vec<_> = (0..40).map(|i| entry(&format!("item{i}"), if i % 3 == 0 { 0o040755 } else { 0o100644 })).collect();
        // Some of them, not in their order, and one that is gone from the listing.
        let mut paths: Vec<String> = entries.iter().rev().step_by(2).map(|e| e.path.clone()).collect();
        paths.push("/gone".into());
        let one_by_one: Vec<(String, bool)> =
            paths.iter().map(|path| (path.clone(), entries.iter().any(|e| &e.path == path && e.is_dir()))).collect();
        assert!(one_by_one.iter().any(|(_, is_dir)| *is_dir));
        assert_eq!(super::with_kinds(&paths, &entries), one_by_one);
    }

    #[test]
    fn keeping_both_gives_taken_names_free_ones_that_no_other_item_takes() {
        use super::keep_both_targets;
        let pairs = vec![("/a/app.conf".to_string(), "/b/app.conf".to_string()), ("/a/app (1).conf".to_string(), "/b/app (1).conf".to_string()), ("/a/new".to_string(), "/b/new".to_string())];
        let existing = vec!["app.conf".to_string()];
        let taken: HashSet<String> = ["app.conf", "app (1).conf", "new"].map(String::from).into();
        let got = keep_both_targets(pairs, "/b", &existing, taken);
        let to: Vec<&str> = got.iter().map(|(_, to)| to.as_str()).collect();
        assert_eq!(to, ["/b/app (2).conf", "/b/app (1).conf", "/b/new"]);
    }

    #[test]
    fn copy_or_move_to_its_own_folder_typed_with_a_slash() {
        let taken = HashSet::from(["app.conf".to_string()]);
        let paths = || vec!["/srv/app/app.conf".to_string()];
        for typed in ["/srv/app/", "/srv/app/.", "/srv//app"] {
            let dest = clean_path(typed);
            assert_eq!(dest, "/srv/app", "{typed}");
            assert_eq!(copy_targets(CopyOp::Copy, paths(), &dest, &taken), [("/srv/app/app.conf".to_string(), "/srv/app/app (1).conf".to_string())]);
            assert!(copy_targets(CopyOp::Move, paths(), &dest, &taken).is_empty(), "{typed}");
        }
        assert_eq!(clean_path("/"), "/");
        assert_eq!(clean_path("/.."), "/..");
        assert_eq!(clean_path("/var/log/"), "/var/log");
    }

    #[test]
    fn remote_parent_paths_are_left_for_the_server_to_resolve() {
        // /srv/link may point to /data/app: its parent is /data, not /srv.
        assert_eq!(clean_path("/srv/link/../backup/"), "/srv/link/../backup");
        assert_eq!(clean_path("/srv/link/./../backup"), "/srv/link/../backup");
    }

    #[test]
    fn file_icons_match_extensions_case_insensitively() {
        let file = |name: &str| Entry {
            name: name.into(),
            path: format!("/{name}"),
            kind: Kind::File,
            link: false,
            broken_link: false,
            size: Some(1),
            mtime: None,
            mode: None,
            uid: None,
            gid: None,
            access: Access::UNKNOWN,
        };
        assert_eq!(file_icon(&file("CONFIG.TOML")), "file-cog");
        assert_eq!(file_icon(&file("Deploy.SH")), "file-terminal");
        assert_eq!(file_icon(&file("Main.RS")), "file-code");
        assert_eq!(file_icon(&file("photo.JPEG")), "file-image");
        assert_eq!(file_icon(&file("archive.ZST")), "file-archive");
        assert_eq!(file_icon(&file("report.XLSX")), "sheet");
        assert_eq!(file_icon(&file("notes.very_long_extension")), "file-text");
        assert_eq!(file_icon(&file("file.üb")), "file-text");
        assert_eq!(file_icon(&file("README")), "file-text");
    }

    #[test]
    fn sort_rows_matches_reference_across_all_keys_and_directions() {
        let make = |name: &str, is_dir: bool, size: Option<u64>, mtime: Option<u32>, mode: Option<u32>| Entry {
            name: name.into(),
            path: format!("/{name}"),
            kind: if is_dir { Kind::Dir } else { Kind::File },
            link: false,
            broken_link: false,
            size: if is_dir { None } else { size },
            mtime,
            mode,
            uid: Some(1000),
            gid: Some(1000),
            access: Access { read: Allowed::Yes, write: Allowed::Yes, exec: Allowed::Yes },
        };
        let entries = vec![
            make("file10.txt", false, Some(200), Some(100), Some(0o100644)),
            make("File2.txt", false, Some(200), Some(100), Some(0o100755)),
            make(".hidden", false, Some(50), Some(200), None),
            make("beta", true, None, Some(300), Some(0o040755)),
            make("Alpha", true, None, Some(150), Some(0o041777)),
            make("alpha", false, Some(50), Some(100), Some(0o104755)),
            make("Alpha", false, Some(50), Some(100), Some(0o104755)),
            make("v010b", false, None, None, None),
            make("v10a", false, Some(10), Some(50), Some(0o100600)),
        ];
        for show_hidden in [false, true] {
            for key in [SortKey::Name, SortKey::Size, SortKey::Modified, SortKey::Perms] {
                for asc in [true, false] {
                    let mut expected: Vec<usize> =
                        (0..entries.len()).filter(|&i| show_hidden || !entries[i].is_hidden()).collect();
                    let modes: Vec<String> =
                        if key == SortKey::Perms { entries.iter().map(|e| e.mode_string()).collect() } else { Vec::new() };
                    expected.sort_by(|&ia, &ib| {
                        let (a, b) = (&entries[ia], &entries[ib]);
                        let dirs = b.is_dir().cmp(&a.is_dir());
                        if !dirs.is_eq() {
                            return dirs;
                        }
                        let by_name = || natural_cmp(&a.name, &b.name);
                        let order = match key {
                            SortKey::Name => by_name(),
                            SortKey::Size => a.size.cmp(&b.size).then_with(by_name),
                            SortKey::Modified => a.mtime.cmp(&b.mtime).then_with(by_name),
                            SortKey::Perms => modes[ia].cmp(&modes[ib]).then_with(by_name),
                        };
                        if asc { order } else { order.reverse() }
                    });
                    assert_eq!(sort_rows(&entries, show_hidden, (key, asc)), expected, "show_hidden={show_hidden} asc={asc}");
                }
            }
        }
    }

    #[test]
    fn selection_cache_tracks_summary_drag_payload_and_invalidation() {
        let entries = vec![
            Entry {
                name: "a.bin".into(),
                path: "/a.bin".into(),
                kind: Kind::File,
                link: false,
                broken_link: false,
                size: Some(120),
                mtime: None,
                mode: None,
                uid: None,
                gid: None,
                access: Access { read: Allowed::Yes, write: Allowed::Yes, exec: Allowed::No },
            },
            Entry {
                name: "locked.bin".into(),
                path: "/locked.bin".into(),
                kind: Kind::File,
                link: false,
                broken_link: false,
                size: Some(80),
                mtime: None,
                mode: None,
                uid: None,
                gid: None,
                access: Access { read: Allowed::No, write: Allowed::No, exec: Allowed::No },
            },
        ];
        let rows = vec![0, 1];
        let mut cache = SelectionCache::default();
        let mut selected = HashSet::from(["/locked.bin".to_string()]);
        assert_eq!(cache.summary(&entries, &rows, &selected), SelectionSummary { bytes: 80, can_download: false });
        let first_drag = cache.dragged(&entries, &rows, &selected);
        assert_eq!(first_drag.as_ref(), ["/locked.bin"]);
        // Repeated calls reuse the exact same Arc allocation.
        assert!(Arc::ptr_eq(&first_drag, &cache.dragged(&entries, &rows, &selected)));
        selected.insert("/a.bin".into());
        cache.invalidate();
        assert_eq!(cache.summary(&entries, &rows, &selected), SelectionSummary { bytes: 200, can_download: true });
        assert_eq!(cache.dragged(&entries, &rows, &selected).as_ref(), ["/a.bin", "/locked.bin"]);
    }

    #[test]
    #[ignore = "File browser large-folder sorting and selection micro-benchmark"]
    fn bench_file_browser_large_folder() {
        let n = 50_000usize;
        let entries: Vec<Entry> = (0..n)
            .map(|i| {
                let is_dir = i % 10 == 0;
                let name = if is_dir {
                    format!("project_{:02}_dir_{}", i % 37, (i * 7919) % n)
                } else {
                    format!("service_{:02}_log_{}.txt", i % 53, (i * 6271) % n)
                };
                Entry {
                    path: format!("/var/log/{name}"),
                    name,
                    kind: if is_dir { Kind::Dir } else { Kind::File },
                    link: false,
                    broken_link: false,
                    size: if is_dir { None } else { Some(((i * 4099) % 10_000_000) as u64) },
                    mtime: Some(1_700_000_000 + ((i * 997) % 10_000_000) as u32),
                    mode: Some(if is_dir { 0o040755 } else if i % 7 == 0 { 0o100755 } else { 0o100644 }),
                    uid: Some(1000),
                    gid: Some(1000),
                    access: Access { read: Allowed::Yes, write: Allowed::Yes, exec: Allowed::Yes },
                }
            })
            .collect();

        for (label, key) in [
            ("Name", SortKey::Name),
            ("Size", SortKey::Size),
            ("Modified", SortKey::Modified),
            ("Perms", SortKey::Perms),
        ] {
            let t0 = std::time::Instant::now();
            let rows = sort_rows(&entries, true, (key, true));
            let elapsed = t0.elapsed();
            std::hint::black_box(&rows);
            eprintln!("sort 50k by {label:<8} = {elapsed:?}");
        }

        // What the delete dialog says of 10,000 files, as it did on each of its frames and does once.
        let files: Vec<String> = entries.iter().filter(|e| !e.is_dir()).take(10_000).map(|e| e.path.clone()).collect();
        let t0 = std::time::Instant::now();
        let each = files.iter().any(|path| entries.iter().find(|e| e.path == *path).is_some_and(|e| e.is_dir()));
        let (looked_up, t0) = (t0.elapsed(), std::time::Instant::now());
        assert_eq!(any_folder(&files, &entries), each);
        eprintln!("folders among 10k of 50k items: one by one {looked_up:?}, together {:?}", t0.elapsed());

        // Simulate 100 render frames with 10,000 items selected (e.g. scrolling after Ctrl+A).
        let rows: Vec<usize> = (0..entries.len()).collect();
        let selected: HashSet<String> = rows.iter().take(10_000).map(|&i| entries[i].path.clone()).collect();
        let mut cache = SelectionCache::default();
        let t0 = std::time::Instant::now();
        let mut total_bytes = 0u64;
        let mut dragged_count = 0usize;
        for _ in 0..100 {
            let summary = cache.summary(&entries, &rows, &selected);
            let dragged = cache.dragged(&entries, &rows, &selected);
            if summary.can_download {
                total_bytes = total_bytes.wrapping_add(summary.bytes);
                dragged_count += dragged.len();
            }
        }
        let render_100 = t0.elapsed();
        eprintln!(
            "100 render frames (50k rows, 10k selected) = {render_100:?} ({:.4} ms/frame, bytes={total_bytes}, dragged={dragged_count})",
            render_100.as_secs_f64() * 1e3 / 100.0
        );
    }
}
