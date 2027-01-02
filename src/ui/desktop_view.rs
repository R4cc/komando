//! A Remote Desktop Session's pane: the remote screen, scaled down to fit, with keyboard and
//! mouse going to it while it has focus, and cards for connecting, signing in, trusting an RDP
//! certificate and reconnecting.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use futures::channel::oneshot;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, ClipboardItem, Context, Corners, ElementInputHandler, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyDownEvent, KeyUpEvent, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, RenderImage, ScrollDelta, ScrollEvent, SharedString, Subscription, Task, UTF16Selection, Window, actions, canvas, div, point,
    prelude::*, px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};
use zeroize::Zeroizing;

use crate::desktop::capture::{self, Capture, HookedKey};
use crate::desktop::keys::Code;
use crate::desktop::{self, Button, Connection, DesktopEvent, DesktopPrompt, Input as DesktopInput, Key, Protocol, SignIn, Status, Target};
use crate::model::{Quality, Scaling, ViewerOptions};
use crate::theme::{Appearance};
use crate::ui::widgets::{ButtonKind, button, dialog_card, dialog_mono, dialog_text, password_input, spinner};

/// The key context of a desktop pane, so Tab goes to the remote desktop instead of moving focus.
pub const CONTEXT: &str = "RemoteDesktop";

actions!(remote_desktop, [SendTab, SendBackTab]);

pub(crate) mod tiles;
mod toolbar;

use tiles::TiledImage;

/// In full screen, how near the top edge the pointer brings the toolbar out, and how far below
/// it the toolbar goes away again (far enough for its menus).
const REVEAL_EDGE: f32 = 6.;
const HIDE_BELOW: f32 = 280.;

/// How long the pane must keep a new size before an RDP server is asked to follow it, so
/// dragging the window's edge doesn't resize the remote desktop at every step.
const RESIZE_SETTLE: Duration = Duration::from_millis(400);

pub enum DesktopViewEvent {
    /// Status changed (the sidebar and title bar show it).
    Changed,
    /// Signed in with a typed password and "Remember" ticked: save it for the Host.
    Remember {
        user: Option<String>,
        password: Zeroizing<String>,
        endpoint: Option<String>,
    },
    Reconnect,
    EditHost,
    /// The desktop goes through the Host's SSH Session, which isn't connected: open it.
    OpenSsh,
    /// Move this Session to a new Komando window.
    MoveToNewWindow,
    /// Its toolbar changed `options`: keep them for the Host. A new quality takes a reconnect.
    Options { reconnect: bool },
}

impl EventEmitter<DesktopViewEvent> for DesktopView {}

enum ActivePrompt {
    SignIn {
        user: Option<Entity<InputState>>,
        password: Entity<InputState>,
        remember: bool,
        error: Option<String>,
        reply: Option<oneshot::Sender<Option<SignIn>>>,
    },
    Certificate {
        fingerprint: String,
        previous: Option<String>,
        reply: Option<oneshot::Sender<bool>>,
    },
}

/// Where the picture was last drawn, for mapping the pointer onto the remote screen.
#[derive(Clone, Copy)]
struct Placement {
    bounds: Bounds<Pixels>,
    /// Remote pixels per logical pixel, across and down (they differ when stretched).
    remote_per_px: (f32, f32),
    /// Remote pixels shown per screen pixel, as a percentage, across.
    zoom: f32,
}

pub struct DesktopView {
    pub protocol: Protocol,
    /// The Host's name, for the cards.
    pub host: SharedString,
    /// "10.0.4.21:3389", with " through SSH" when tunneled.
    pub target: SharedString,
    pub status: Status,
    /// Ask an RDP server for a desktop the pane's size, and again when it changes.
    pub fit_desktop: bool,
    /// Waiting for the Host's SSH Session before connecting through it.
    pub waiting_for_ssh: bool,
    /// Waiting for the Vault to be unlocked, or gone on without, before connecting with the
    /// password saved there.
    waiting_for_vault: bool,
    /// Scaling, quality and input options, from the Host and changed in the toolbar.
    pub options: ViewerOptions,
    /// What Auto quality picked for the last connection, for the toolbar.
    pub picked: Option<Quality>,
    focus: FocusHandle,
    connection: Option<Connection>,
    /// Endpoint (`address:port[ via SSH]`) the active connection attempt was started against.
    connected_endpoint: Option<String>,
    _events: Option<Task<()>>,
    /// The remote screen as last drawn, one image per tile.
    image: Option<TiledImage>,
    /// A strongly blurred, small copy of the last frame while the desktop isn't live.
    blurred: Option<Arc<RenderImage>>,
    blur_task: Option<Task<()>>,
    image_current: bool,
    remote_size: (u32, u32),
    drawn_version: u64,
    /// Images replaced since the last frame, removed from the GPU atlas when it is drawn.
    stale: Vec<Arc<RenderImage>>,
    prompt: Option<ActivePrompt>,
    /// The pane's bounds and the window's scale, as last laid out.
    #[allow(clippy::type_complexity)]
    pane: Rc<Cell<Option<(Bounds<Pixels>, f32)>>>,
    placement: Rc<Cell<Option<Placement>>>,
    /// The size last asked of the RDP server, and the timer that asks for a new one.
    requested: Option<(u32, u32)>,
    resize: Option<Task<()>>,
    /// Keys sent down and not yet up, by scancode, each with the code it went down as (let go
    /// as that, whatever the modifiers are by then), and the modifiers the remote side has down.
    held: HashMap<u16, Code>,
    modifiers: Modifiers,
    /// Mouse buttons pressed on the picture and not yet let go.
    pressed: HashSet<MouseButton>,
    /// The remote pointer position last sent to the engine, so HiDPI / scaled moves that map to
    /// the same remote pixel and clicks at the current position don't resend redundant packets.
    last_pointer: Option<(u16, u16)>,
    /// The Komando window the pane is shown in. Its prompts and pictures belong to that
    /// window (see `bind`).
    window: Option<AnyWindowHandle>,
    /// A question that came while the pane was between windows, asked once it has one.
    pending_prompt: Option<DesktopPrompt>,
    /// The pointer over the pane, for panning a desktop shown at actual size.
    pointer: Rc<Cell<Option<Point<Pixels>>>>,
    /// Keys taken from Windows for this desktop (see `desktop::capture`), and what it takes.
    capture: Option<(UnboundedSender<HookedKey>, Capture)>,
    _captured: Option<Task<()>>,
    /// In full screen: the toolbar is out.
    toolbar_out: bool,
    /// The text last passed through the clipboard, either way, with this PC's line breaks:
    /// what is already on both sides isn't sent again, nor sent back where it came from.
    clipboard_seen: Option<String>,
    /// A Vault password or key on this PC's clipboard, kept from the desktop until its toolbar
    /// button shares it: "password" or "key".
    withheld: Option<&'static str>,
    /// Hash of a Vault secret explicitly shared with this desktop, so we withdraw it when
    /// Settings → Vault clears the local clipboard after 30 seconds.
    shared_secret: Option<[u8; 32]>,
    _window_subscriptions: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// The Vault password or key last copied, while it may still be on the clipboard (Settings →
/// Vault takes it off after 30 seconds). Desktops share it only when asked. Kept as a hash, so
/// the secret isn't held here too.
#[derive(Default)]
pub struct CopiedSecret(Option<([u8; 32], &'static str)>);

impl gpui::Global for CopiedSecret {}

impl CopiedSecret {
    fn hash(text: &str) -> [u8; 32] {
        use sha2::Digest as _;
        sha2::Sha256::digest(text.as_bytes()).into()
    }

    /// `text`, a "password" or "key", was copied from the Vault.
    pub fn copied(text: &str, kind: &'static str, cx: &mut App) {
        cx.set_global(Self(Some((Self::hash(text), kind))));
    }

    /// `text` is off the clipboard, unless a newer secret was copied since.
    pub fn cleared(text: &str, cx: &mut App) {
        if cx.try_global::<Self>().and_then(|s| s.0).is_some_and(|(hash, _)| hash == Self::hash(text)) {
            cx.set_global(Self(None));
        }
    }

    /// Whether `text` is the copied secret, and which kind.
    fn kind_of(text: &str, cx: &App) -> Option<&'static str> {
        let (hash, kind) = cx.try_global::<Self>()?.0?;
        (hash == Self::hash(text)).then_some(kind)
    }
}

impl Focusable for DesktopView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DesktopView {
    pub fn new(protocol: Protocol, host: SharedString, target: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let mut this = Self {
            protocol,
            host,
            target,
            status: Status::Connecting,
            fit_desktop: true,
            waiting_for_ssh: false,
            waiting_for_vault: false,
            options: ViewerOptions::default(),
            picked: None,
            focus,
            connection: None,
            connected_endpoint: None,
            _events: None,
            image: None,
            blurred: None,
            blur_task: None,
            image_current: false,
            remote_size: (0, 0),
            drawn_version: 0,
            stale: vec![],
            prompt: None,
            pane: Rc::default(),
            placement: Rc::default(),
            requested: None,
            resize: None,
            held: HashMap::new(),
            pressed: HashSet::new(),
            last_pointer: None,
            modifiers: Modifiers::default(),
            window: None,
            pending_prompt: None,
            pointer: Rc::default(),
            capture: None,
            _captured: None,
            toolbar_out: false,
            clipboard_seen: None,
            withheld: None,
            shared_secret: None,
            _window_subscriptions: vec![],
            _subscriptions: vec![],
        };
        // The copied secret was cleared or replaced: the button that shares it may go, and any
        // desktop that had it explicitly shared withdraws its clipboard offer too.
        let secret = cx.observe_global::<CopiedSecret>(|this, cx| {
            if let Some(hash) = this.shared_secret {
                let still_active = cx.try_global::<CopiedSecret>().and_then(|s| s.0).is_some_and(|(h, _)| h == hash);
                if !still_active {
                    this.shared_secret = None;
                    this.clipboard_seen = None;
                    this.send(DesktopInput::Clipboard(String::new()));
                }
            }
            if this.withheld.is_some() {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                this.withheld = text.and_then(|text| CopiedSecret::kind_of(&text, cx));
                cx.notify();
            }
        });
        this._subscriptions.push(secret);
        this.bind(window, cx);
        this
    }

    /// Show the pane in `window` from now on: when it is created, and when its Session moves
    /// to another Komando window. Call `leave` on the window it was in too, while that one is
    /// still open.
    pub fn bind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window = Some(window.window_handle());
        // Keys held when the keyboard leaves would stay down on the remote side.
        let blur = cx.on_blur(&self.focus, window, |this, window, cx| {
            this.release_all();
            this.refresh_capture(window, cx);
        });
        // Text copied here since the desktop last had the keyboard goes to it now, so it is
        // there to paste. There is no notice of a copy on this PC: it can only have happened
        // while the keyboard was elsewhere.
        let focused = cx.on_focus(&self.focus, window, |this, _, cx| this.offer_clipboard(cx));
        let activated = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                // Not left to `on_blur`, which comes with the next frame: a window being
                // minimized draws none, and its desktop would go on taking the Windows key from
                // Komando's other windows, with the keys held here still down.
                this.release_all();
                this.stop_capture();
            } else if this.focus.is_focused(window) {
                this.offer_clipboard(cx);
            }
        });
        let release = cx.on_release_in(window, |this, window, _| {
            let images = this.image.take().into_iter().flat_map(TiledImage::into_images);
            for image in images.chain(this.blurred.take()).chain(this.stale.drain(..)) {
                let _ = window.drop_image(image);
            }
            this.stop_capture();
        });
        self._window_subscriptions = vec![blur, focused, activated, release];
        // A resize waiting to settle was measured in the other window.
        self.resize = None;
        if let Some(prompt) = self.pending_prompt.take() {
            self.show_prompt(prompt, window, cx);
        }
        cx.notify();
    }

    /// The pane is no longer shown in `window`: free the picture's copy on its GPU. The
    /// picture itself stays, and is drawn in the next window.
    pub fn leave(&mut self, window: &mut Window) {
        let images = self.image.clone().into_iter().flat_map(TiledImage::into_images);
        for image in images.chain(self.blurred.clone()).chain(self.stale.drain(..)) {
            let _ = window.drop_image(image);
        }
        self.last_pointer = None;
        self.release_all();
        // A window that closes draws no more frames to notice it in.
        self.stop_capture();
    }

    /// Drop GPU textures and retained full-resolution frame copies while the desktop is not
    /// displayed in any window. A connected desktop rebuilds its image from `connection.picture`
    /// on the next paint; a disconnected desktop keeps only its tiny blurred snapshot.
    pub fn release_hidden(&mut self, mut window: Option<&mut Window>) -> bool {
        let mut drop_img = |img: Arc<RenderImage>| {
            if let Some(window) = window.as_deref_mut() {
                let _ = window.drop_image(img);
            }
        };
        let mut freed = false;
        for old in self.stale.drain(..) {
            drop_img(old);
            freed = true;
        }
        if self.connection.is_some() {
            // The live framebuffer stays in `connection.picture`; drop the rendered copy until
            // this desktop is displayed again. Keep any blurred snapshot while reconnecting.
            if self.is_connected() && self.image_current {
                self.blur_task = None;
                if let Some(old) = self.blurred.take() {
                    drop_img(old);
                    freed = true;
                }
            }
            if let Some(old) = self.image.take() {
                old.into_images().into_iter().for_each(&mut drop_img);
                self.drawn_version = 0;
                freed = true;
            }
        } else if self.blurred.is_some()
            && let Some(old) = self.image.take()
        {
            old.into_images().into_iter().for_each(&mut drop_img);
            self.drawn_version = 0;
            freed = true;
        }
        freed
    }

    /// The pane's size as last laid out.
    pub fn pane_size(&self) -> Option<gpui::Size<Pixels>> {
        self.pane.get().map(|(bounds, _)| bounds.size)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    /// The size to ask a server for: the pane in device pixels, and the display's scale in
    /// percent. Before the pane was laid out, the window less the sidebar.
    pub fn desired_size(&self, window: &Window) -> (u32, u32, u32) {
        // The scale of the window the pane was last laid out in: one on another monitor may
        // differ from the window asking (Reconnect from another Komando window).
        let scale = self.pane.get().map_or_else(|| window.scale_factor(), |(_, scale)| scale);
        let logical = match self.pane.get() {
            Some((bounds, _)) => bounds.size,
            None => {
                let window = window.bounds().size;
                size(window.width - px(300.), window.height - px(60.))
            }
        };
        let device = |v: Pixels| (f32::from(v) * scale).round().max(200.) as u32;
        (device(logical.width), device(logical.height), (scale * 100.).round() as u32)
    }

    /// Start connecting, ending any connection this pane had.
    pub fn connect(&mut self, target: Target, cx: &mut Context<Self>) {
        self.close();
        self.waiting_for_ssh = false;
        self.waiting_for_vault = false;
        self.drawn_version = 0;
        self.image_current = false;
        self.requested = Some(target.size);
        self.status = Status::Connecting;
        self.connected_endpoint = Some(format!(
            "{}:{}{}",
            target.address,
            target.port,
            if matches!(target.route, desktop::Route::Ssh { .. }) { " via SSH" } else { "" },
        ));
        // A new session has nothing on offer yet.
        self.clipboard_seen = None;
        let mut connection = desktop::spawn(target);
        let mut events = std::mem::replace(&mut connection.events, futures::channel::mpsc::unbounded().1);
        self.connection = Some(connection);
        // Each event goes to the window the pane is in at the time: it may move between windows.
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let Ok(window) = this.read_with(cx, |this, _| this.window) else { break };
                let mut event = Some(event);
                let shown = window.and_then(|window| {
                    window
                        .update(cx, |_, window, cx| {
                            let event = event.take().expect("an event");
                            this.update(cx, |this, cx| this.on_event(event, window, cx))
                        })
                        .ok()
                });
                let handled = match (shown, event) {
                    (Some(result), _) => result.is_ok(),
                    // Its window just closed: the pane is on its way back to Komando's.
                    (None, Some(event)) => this.update(cx, |this, cx| this.on_event_between_windows(event, cx)).is_ok(),
                    (None, None) => false,
                };
                if !handled {
                    break;
                }
            }
        }));
        cx.emit(DesktopViewEvent::Changed);
        cx.notify();
    }

    /// Show that the desktop waits for the Host's SSH Session.
    pub fn wait_for_ssh(&mut self, reason: &str, cx: &mut Context<Self>) {
        self.close();
        self.waiting_for_ssh = true;
        self.waiting_for_vault = false;
        self.status = Status::Disconnected(reason.into());
        cx.emit(DesktopViewEvent::Changed);
        cx.notify();
    }

    /// Show that the desktop waits for the Vault, whose unlock popover is open: not
    /// connecting yet, and not failed either.
    pub fn wait_for_vault(&mut self, cx: &mut Context<Self>) {
        self.close();
        self.waiting_for_ssh = false;
        self.waiting_for_vault = true;
        self.status = Status::Disconnected(crate::session::WAITING_FOR_VAULT.into());
        cx.emit(DesktopViewEvent::Changed);
        cx.notify();
    }

    /// End the connection and say why (the picture stays blurred under the reason).
    pub fn end(&mut self, reason: &str, cx: &mut Context<Self>) {
        self.close();
        self.waiting_for_ssh = false;
        self.waiting_for_vault = false;
        self.status = Status::Disconnected(reason.into());
        cx.emit(DesktopViewEvent::Changed);
        cx.notify();
    }

    /// End the connection (the picture stays, as a terminal keeps its Scrollback).
    pub fn close(&mut self) {
        if let Some(connection) = self.take_connection() {
            connection.send(DesktopInput::Close);
        }
        self.prompt = None;
        self.pending_prompt = None;
        self._events = None;
        self.resize = None;
        self.held.clear();
        self.pressed.clear();
        self.last_pointer = None;
        self.modifiers = Modifiers::default();
    }

    /// End the connection, keeping its last picture to show blurred: a hidden pane has let go
    /// of its own copy (`release_hidden`).
    fn take_connection(&mut self) -> Option<Connection> {
        let connection = self.connection.take()?;
        if self.image.is_none() && self.blurred.is_none() {
            // A desktop that panicked while it drew still has its picture.
            let mut picture = connection.picture.lock().unwrap_or_else(|err| err.into_inner());
            if picture.width > 0 && picture.height > 0 {
                let update = picture.take_tiles(None);
                self.remote_size = (update.grid.width, update.grid.height);
                TiledImage::apply(&mut self.image, update);
            }
        }
        Some(connection)
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.status, Status::Connected)
    }

    /// Press `keys` in order and let them go in reverse: a shortcut the keyboard here can't send.
    fn send_combo(&self, keys: &[Code]) {
        for key in keys {
            self.send(DesktopInput::Key { key: Key::Code(*key), down: true });
        }
        for key in keys.iter().rev() {
            self.send(DesktopInput::Key { key: Key::Code(*key), down: false });
        }
    }

    /// The Host's options, as the desktop connects. Not kept again: they came from there.
    pub fn set_options(&mut self, options: ViewerOptions, cx: &mut Context<Self>) {
        self.options = options;
        cx.notify();
    }

    /// The toolbar changed an option: apply it and have it kept for the Host.
    fn change_options(&mut self, change: impl FnOnce(&mut ViewerOptions), cx: &mut Context<Self>) {
        let before = self.options;
        change(&mut self.options);
        if self.options == before {
            return;
        }
        if self.options.view_only && !before.view_only {
            self.release_all();
        }
        let sharing = self.options.shares_clipboard();
        if sharing != before.shares_clipboard() {
            self.send(DesktopInput::ShareClipboard(sharing));
            // Turned back on: what is on this PC's clipboard now is offered.
            self.clipboard_seen = None;
            if sharing {
                self.offer_clipboard(cx);
            }
        }
        if let Some(fit) = self.options.match_window.filter(|_| self.options.match_window != before.match_window) {
            self.fit_desktop = fit;
            // Following the pane again asks for its size, even the one asked before.
            self.requested = None;
        }
        let reconnect = self.options.quality != before.quality;
        cx.emit(DesktopViewEvent::Options { reconnect });
        cx.notify();
    }

    /// Keyboard and mouse go to the desktop: it is connected, nothing is being asked, and it
    /// isn't view-only.
    fn accepts_input(&self) -> bool {
        self.is_connected() && self.prompt.is_none() && !self.options.view_only
    }

    /// Take the keys Windows keeps for itself while the desktop has the keyboard in the
    /// window in front, and give them back otherwise.
    fn refresh_capture(&mut self, window: &Window, cx: &mut Context<Self>) {
        let wanted = Capture {
            shortcuts: self.options.send_shortcuts,
            media: self.options.send_media_keys,
            volume: self.options.send_volume_keys,
        };
        let on = wanted.any() && self.accepts_input() && self.focus.is_focused(window) && window.is_window_active();
        match (&self.capture, on) {
            (Some((_, current)), true) if *current == wanted => {}
            (Some((sender, _)), true) => {
                capture::start(wanted, sender.clone());
                self.capture = Some((sender.clone(), wanted));
            }
            (None, true) => {
                let (sender, mut keys) = futures::channel::mpsc::unbounded();
                capture::start(wanted, sender.clone());
                self.capture = Some((sender, wanted));
                self._captured = Some(cx.spawn(async move |this, cx| {
                    while let Some(key) = keys.next().await {
                        if this.update(cx, |this, _| this.hooked(key)).is_err() {
                            break;
                        }
                    }
                }));
            }
            (_, false) => self.stop_capture(),
        }
    }

    /// Give Windows back the keys taken from it.
    fn stop_capture(&mut self) {
        if let Some((sender, _)) = self.capture.take() {
            capture::stop(&sender);
        }
        self._captured = None;
    }

    /// A key taken from Windows for this desktop.
    fn hooked(&mut self, key: HookedKey) {
        if !self.accepts_input() {
            return;
        }
        if key.down {
            self.held.insert(key.code.scancode, key.code);
        } else {
            self.held.remove(&key.code.scancode);
        }
        self.send(DesktopInput::Key { key: Key::Code(key.code), down: key.down });
    }

    pub fn has_prompt(&self) -> bool {
        self.prompt.is_some()
    }

    /// Give the keyboard to the open question's field, or to the desktop.
    pub fn focus_prompt(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match &self.prompt {
            Some(ActivePrompt::SignIn { user: Some(user), .. }) if user.read(cx).value().is_empty() => user.focus_handle(cx),
            Some(ActivePrompt::SignIn { password, .. }) => password.focus_handle(cx),
            _ => self.focus.clone(),
        };
        if !handle.is_focused(window) {
            window.focus(&handle, cx);
        }
    }

    /// Escape on the open question: its Cancel button.
    pub fn cancel_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prompt {
            Some(ActivePrompt::SignIn { .. }) => self.answer_sign_in(false, window, cx),
            Some(ActivePrompt::Certificate { .. }) => self.answer_certificate(false, window, cx),
            None => {}
        }
    }

    fn send(&self, input: DesktopInput) {
        if let Some(connection) = &self.connection {
            connection.send(input);
        }
    }

    fn send_pointer(&mut self, x: u16, y: u16) {
        if self.last_pointer != Some((x, y)) {
            self.last_pointer = Some((x, y));
            self.send(DesktopInput::Pointer { x, y });
        }
    }

    fn release_all(&mut self) {
        self.held.clear();
        self.pressed.clear();
        self.last_pointer = None;
        self.modifiers = Modifiers::default();
        // A mouse drag can be held even when no key is down.
        self.send(DesktopInput::ReleaseAll);
    }

    /// Offer the text on this PC's clipboard to the desktop, unless it is already there.
    /// View only sends nothing to the desktop, the clipboard included.
    fn offer_clipboard(&mut self, cx: &mut Context<Self>) {
        self.offer_clipboard_with(false, cx);
    }

    /// Offer the clipboard's text, a Vault password or key too if `secret`. Otherwise one
    /// waits for the toolbar's button: a desktop can be focused on the way to somewhere else,
    /// and once offered, its server can read the text whether or not anything is pasted.
    fn offer_clipboard_with(&mut self, secret: bool, cx: &mut Context<Self>) {
        let was = self.withheld.take();
        if self.options.shares_clipboard() && self.accepts_input() {
            let text = cx.read_from_clipboard().and_then(|item| item.text()).filter(|text| !text.is_empty());
            if let Some(text) = text.filter(|text| self.clipboard_seen.as_ref() != Some(text)) {
                match CopiedSecret::kind_of(&text, cx) {
                    Some(kind) if !secret => self.withheld = Some(kind),
                    Some(_) => {
                        self.shared_secret = Some(CopiedSecret::hash(&text));
                        self.send(DesktopInput::Clipboard(text.clone()));
                        self.clipboard_seen = Some(text);
                    }
                    None => {
                        self.shared_secret = None;
                        self.send(DesktopInput::Clipboard(text.clone()));
                        self.clipboard_seen = Some(text);
                    }
                }
            }
        }
        if self.withheld != was {
            cx.notify();
        }
    }

    /// Share the withheld Vault password or key, and give the desktop the keyboard to paste it.
    fn share_withheld(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.offer_clipboard_with(true, cx);
        window.focus(&self.focus, cx);
    }

    /// Text copied on the desktop: onto this PC's clipboard.
    fn take_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        if !self.options.shares_clipboard() || text.is_empty() {
            return;
        }
        // The PC's clipboard can change while the desktop is unfocused, even if it just
        // sent the same text as last time.
        if self.clipboard_seen.as_ref() == Some(&text)
            && cx.read_from_clipboard().and_then(|item| item.text()).as_ref() == Some(&text)
        {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        // Something newer took the place of a shared Vault password: once that is cleared, there
        // is nothing to withdraw from the desktop.
        if self.shared_secret.is_some_and(|secret| secret != CopiedSecret::hash(&text)) {
            self.shared_secret = None;
        }
        self.clipboard_seen = Some(text);
    }

    fn on_event(&mut self, event: DesktopEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DesktopEvent::Status(status) => {
                if matches!(status, Status::Disconnected(_)) {
                    self.prompt = None;
                    self.take_connection();
                }
                let connected = matches!(status, Status::Connected) && !self.is_connected();
                self.status = status;
                self.prepare_blurred_image(cx);
                // Connected with the keyboard already in the pane: its focus came too early
                // to offer anything.
                if connected && self.focus.is_focused(window) {
                    self.offer_clipboard(cx);
                }
                cx.emit(DesktopViewEvent::Changed);
                cx.notify();
            }
            DesktopEvent::Clipboard(text) => self.take_clipboard(text, cx),
            DesktopEvent::Quality(quality) => {
                self.picked = Some(quality);
                cx.notify();
            }
            DesktopEvent::Picture => cx.notify(),
            DesktopEvent::Prompt(prompt) => {
                self.show_prompt(prompt, window, cx);
                cx.notify();
            }
            DesktopEvent::Remember { user, password } => cx.emit(DesktopViewEvent::Remember {
                user,
                password,
                endpoint: self.connected_endpoint.clone(),
            }),
        }
    }

    /// An event while the pane has no open window: a question waits for the next one.
    fn on_event_between_windows(&mut self, event: DesktopEvent, cx: &mut Context<Self>) {
        match event {
            DesktopEvent::Prompt(prompt) => {
                self.pending_prompt = Some(prompt);
                cx.notify();
            }
            DesktopEvent::Status(status) => {
                if matches!(status, Status::Disconnected(_)) {
                    self.pending_prompt = None;
                    self.take_connection();
                }
                self.status = status;
                self.prepare_blurred_image(cx);
                cx.emit(DesktopViewEvent::Changed);
                cx.notify();
            }
            DesktopEvent::Picture => cx.notify(),
            DesktopEvent::Remember { user, password } => cx.emit(DesktopViewEvent::Remember {
                user,
                password,
                endpoint: self.connected_endpoint.clone(),
            }),
            // The clipboard is the computer's, not a window's: it still applies.
            DesktopEvent::Clipboard(text) => self.take_clipboard(text, cx),
            DesktopEvent::Quality(quality) => {
                self.picked = Some(quality);
                cx.notify();
            }
        }
    }

    /// Whether the keyboard is in this pane (or nowhere), so a question arriving may take it.
    /// A desktop connecting behind another Session asks once it is shown (`focus_prompt`),
    /// instead of pulling typing into a field nobody can see.
    fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx) || window.focused(cx).is_none()
    }

    fn show_prompt(&mut self, prompt: DesktopPrompt, window: &mut Window, cx: &mut Context<Self>) {
        match prompt {
            DesktopPrompt::SignIn { user, needs_user, error, reply } => {
                let submit = |this: &mut Self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
                    match event {
                        InputEvent::PressEnter { .. } => this.answer_sign_in(true, window, cx),
                        // Typing again answers the complaint.
                        InputEvent::Change => {
                            if let Some(ActivePrompt::SignIn { error, .. }) = this.prompt.as_mut()
                                && error.take().is_some()
                            {
                                cx.notify();
                            }
                        }
                        _ => {}
                    }
                };
                let user = needs_user.then(|| {
                    let input = cx
                        .new(|cx| InputState::new(window, cx).placeholder("User, or DOMAIN\\user").default_value(user.unwrap_or_default()));
                    self._subscriptions.push(cx.subscribe_in(&input, window, submit));
                    input
                });
                let password = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Password"));
                self._subscriptions.push(cx.subscribe_in(&password, window, submit));
                self.prompt = Some(ActivePrompt::SignIn { user, password, remember: false, error, reply: Some(reply) });
                if self.has_keyboard(window, cx) {
                    self.focus_prompt(window, cx);
                }
            }
            DesktopPrompt::Certificate { fingerprint, previous, reply } => {
                self.prompt = Some(ActivePrompt::Certificate { fingerprint, previous, reply: Some(reply) });
                if self.has_keyboard(window, cx) {
                    window.focus(&self.focus, cx);
                }
            }
        }
    }

    fn answer_sign_in(&mut self, submit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActivePrompt::SignIn { user, password, remember, error, reply }) = self.prompt.as_mut() else { return };
        let answer = SignIn {
            user: user.as_ref().map(|u| u.read(cx).value().trim().to_string()),
            password: Zeroizing::new(password.read(cx).value().to_string()),
            remember: *remember,
        };
        if submit && user.is_some() && answer.user.as_deref().is_none_or(str::is_empty) {
            if let Some(user) = user {
                user.update(cx, |state, cx| state.focus(window, cx));
            }
            *error = Some("Enter a user name.".into());
            cx.notify();
            return;
        }
        if let Some(reply) = reply.take() {
            let _ = reply.send(submit.then_some(answer));
        }
        self.prompt = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn answer_certificate(&mut self, trust: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ActivePrompt::Certificate { reply, .. }) = self.prompt.as_mut()
            && let Some(reply) = reply.take()
        {
            let _ = reply.send(trust);
        }
        self.prompt = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // Input

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Escape answers the open question with its Cancel button.
        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && self.prompt.is_some() {
            self.cancel_prompt(window, cx);
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) || !self.accepts_input() {
            return;
        }
        let ks = &event.keystroke;
        let m = &ks.modifiers;
        // Alt+F4 closes Komando and Alt+Space opens its window menu, as everywhere in Windows.
        if m.alt && !m.control && (ks.key == "f4" || ks.key == "space") {
            return;
        }
        desktop::keys::note_layout(cx.keyboard_layout().name());
        let mac_char =
            if cfg!(target_os = "macos") { desktop::keys::mac_option_char(&ks.key, ks.key_char.as_deref(), m.control, m.alt) } else { None };
        let Some(key) = mac_char.or_else(|| desktop::keys::from_keystroke(&ks.key, ks.key_char.as_deref(), m.control, m.alt)) else {
            return;
        };
        // A modifier held down before the pane had the keyboard (Ctrl, then a click into it)
        // was never pressed on the remote side: press it now, or Ctrl+C arrives as C.
        self.sync_modifiers(Modifiers { shift: m.shift || (folds_shift(&ks.key) && window.modifiers().shift), ..*m });
        // Plain text comes back through the input handler (`EntityInputHandler` below), as in the
        // terminal: a key taken here never composes with the dead key before it (´ then e is é).
        if m.is_subset_of(&Modifiers::shift()) && crate::keys::is_text_input(ks.key_char.as_deref()) {
            return;
        }
        if let Key::Code(code) = key {
            self.held.insert(code.scancode, code);
        }
        // An AltGr character: Ctrl and Alt are down on the remote side (see
        // `modifiers_changed`), and with them it would be a shortcut. Let them go around it.
        let lifted: Vec<desktop::keys::Code> = match key {
            Key::Char(_) => [(desktop::keys::CONTROL, self.modifiers.control), (desktop::keys::ALT, self.modifiers.alt)]
                .into_iter()
                .filter_map(|(code, down)| down.then_some(code))
                .collect(),
            Key::Code(_) => vec![],
        };
        for code in &lifted {
            self.send(DesktopInput::Key { key: Key::Code(*code), down: false });
        }
        self.send(DesktopInput::Key { key, down: true });
        for code in &lifted {
            self.send(DesktopInput::Key { key: Key::Code(*code), down: true });
        }
        cx.stop_propagation();
    }

    /// Type text from the platform's text input: a key, a dead-key composition or an IME's commit.
    fn type_text(&mut self, text: &str) {
        if !self.accepts_input() {
            return;
        }
        for c in text.chars().filter(|c| !c.is_control()) {
            self.send(DesktopInput::Key { key: Key::Char(c), down: true });
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Characters typed went down and up at once; only keys sent as keys are held.
        if self.held.is_empty() {
            return;
        }
        let ks = &event.keystroke;
        desktop::keys::note_layout(cx.keyboard_layout().name());
        // Released as the key it went down as (a shortcut, or Shift+1 as `!`), whatever the
        // modifiers are now: Shift let go first must not leave `!` down on the remote side.
        if let Some(code) = desktop::keys::key_code(&ks.key, ks.key_char.as_deref())
            && let Some(pressed) = self.held.remove(&code.scancode)
        {
            self.send(DesktopInput::Key { key: Key::Code(pressed), down: false });
        }
    }

    fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, window: &mut Window, _: &mut Context<Self>) {
        if !self.focus.is_focused(window) || !self.accepts_input() {
            return;
        }
        self.sync_modifiers(event.modifiers);
    }

    /// Press or release modifiers on the remote side until they match `new`.
    fn sync_modifiers(&mut self, new: Modifiers) {
        let old = self.modifiers;
        use desktop::keys::{ALT, CONTROL, SHIFT, WINDOWS};
        // With "Windows key and shortcuts" off, the Windows key is this PC's: the remote side
        // must not open its Start menu as well.
        // macOS: Cmd is Ctrl on the remote side, so Cmd+C and Cmd+V copy and paste there as
        // they do on the Mac. The Windows key is in the Send menu.
        let mac = cfg!(target_os = "macos");
        let windows = self.options.send_shortcuts && !mac;
        // macOS doesn't tell of a key let go while Cmd is down: let them all go with Cmd.
        if mac && old.platform && !new.platform {
            for code in std::mem::take(&mut self.held).into_values() {
                self.send(DesktopInput::Key { key: Key::Code(code), down: false });
            }
        }
        let ctrl = |m: Modifiers| m.control || (mac && m.platform);
        for (code, was, is) in [
            (CONTROL, ctrl(old), ctrl(new)),
            (SHIFT, old.shift, new.shift),
            (ALT, old.alt, new.alt),
            (WINDOWS, old.platform && windows, new.platform && windows),
        ] {
            if was != is {
                self.send(DesktopInput::Key { key: Key::Code(code), down: is });
            }
        }
        self.modifiers = new;
    }

    fn send_tab(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || !self.accepts_input() {
            cx.propagate();
            return;
        }
        let tab = desktop::keys::from_keystroke("tab", None, false, false).expect("tab");
        // Shift is already down on the remote side for Shift+Tab.
        let _ = backwards;
        self.send(DesktopInput::Key { key: tab, down: true });
        self.send(DesktopInput::Key { key: tab, down: false });
    }

    /// The point on the remote screen under `position`, if the picture has been drawn. A
    /// position beside the picture (the bars around a fitted desktop) gives its nearest edge.
    fn remote_point(&self, position: Point<Pixels>) -> Option<(u16, u16)> {
        let placement = self.placement.get()?;
        let local = position - placement.bounds.origin;
        let (x, y) = (f32::from(local.x) * placement.remote_per_px.0, f32::from(local.y) * placement.remote_per_px.1);
        let (w, h) = self.remote_size;
        let clamp = |v: f32, max: u32| v.clamp(0., max.saturating_sub(1) as f32) as u16;
        Some((clamp(x, w), clamp(y, h)))
    }

    /// Whether `position` is on the picture itself, not the bars beside it.
    fn over_picture(&self, position: Point<Pixels>) -> bool {
        self.placement.get().is_some_and(|placement| placement.bounds.contains(&position))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt.is_some() {
            return;
        }
        window.focus(&self.focus, cx);
        // A click beside the picture would otherwise click the remote screen's edge (its
        // taskbar, a window's close button).
        if !self.over_picture(event.position) {
            return;
        }
        if let (Some((x, y)), Some(button)) = (self.remote_point(event.position), button_of(event.button)) {
            self.pressed.insert(event.button);
            self.send_pointer(x, y);
            self.send(DesktopInput::Button { button, down: true });
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        // Only a button pressed on the picture is let go there: a click on the bars beside it
        // must not move the remote pointer to the edge on release.
        if !self.pressed.remove(&event.button) {
            return;
        }
        if let (Some((x, y)), Some(button)) = (self.remote_point(event.position), button_of(event.button)) {
            self.send_pointer(x, y);
            self.send(DesktopInput::Button { button, down: false });
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        // Beside the picture only a drag carries on, held at the edge.
        if self.prompt.is_none()
            && (event.pressed_button.is_some() || self.over_picture(event.position))
            && let Some((x, y)) = self.remote_point(event.position)
        {
            self.send_pointer(x, y);
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Only over the picture, as a move: the bars beside it scroll nothing on the remote side.
        if self.prompt.is_some() || !self.over_picture(event.position) {
            return;
        }
        // gpui gives lines (Windows' "lines per notch", 3 by default) or pixels (touchpads).
        let (dx, dy) = match event.delta {
            ScrollDelta::Lines(d) => (d.x * 40., d.y * 40.),
            ScrollDelta::Pixels(d) => (f32::from(d.x) * 3., f32::from(d.y) * 3.),
        };
        // Each axis on its own: a touchpad's slight vertical drift must not hide a sideways
        // scroll.
        let wheel = |amount: f32| amount.round().clamp(-32_000., 32_000.) as i16;
        let mut sent = false;
        for (vertical, amount) in [(true, wheel(dy)), (false, wheel(-dx))] {
            if amount != 0 {
                // The wheel turns where the pointer is: move it there first.
                if !sent && let Some((x, y)) = self.remote_point(event.position) {
                    self.send_pointer(x, y);
                }
                self.send(DesktopInput::Wheel { vertical, amount });
                sent = true;
            }
        }
        if sent {
            cx.stop_propagation();
        }
    }

    // Drawing

    /// Take a changed picture from the engine as an image gpui can draw.
    fn refresh_image(&mut self, window: &mut Window) {
        for old in self.stale.drain(..) {
            let _ = window.drop_image(old);
        }
        let Some(connection) = &self.connection else { return };
        // Before reading: a change made while reading tells the view again.
        connection.drawn();
        let update = {
            let mut picture = connection.picture.lock().unwrap_or_else(|err| err.into_inner());
            if picture.version == self.drawn_version || picture.width == 0 || picture.height == 0 {
                return;
            }
            // Only the tiles changed since the last frame are copied and uploaded again; a
            // first, resized or wholly redrawn picture comes whole.
            let drawn = self.image.as_ref().filter(|_| self.drawn_version != 0).map(|image| image.grid);
            self.drawn_version = picture.version;
            picture.take_tiles(drawn)
        };
        let (width, height) = (update.grid.width, update.grid.height);
        if self.remote_size != (width, height) {
            self.remote_size = (width, height);
            self.last_pointer = None;
        }
        // The frame on screen may still show the tiles replaced: they leave the GPU after the
        // next one.
        self.stale.extend(TiledImage::apply(&mut self.image, update));
        self.image_current = true;
        self.blur_task = None;
        if let Some(old) = self.blurred.take() {
            self.stale.push(old);
        }
    }

    /// Blur only once per retained frame, off the UI thread. Until it is ready, draw no
    /// frame at all: a disconnected desktop must never look like a live screen.
    fn prepare_blurred_image(&mut self, cx: &mut Context<Self>) {
        if (self.is_connected() && self.image_current) || self.blurred.is_some() || self.blur_task.is_some() {
            return;
        }
        let Some(image) = self.image.clone() else { return };
        let id = image.id;
        let work = cx.background_executor().spawn(async move { blurred_image(&image) });
        self.blur_task = Some(cx.spawn(async move |this, cx| {
            let blurred = work.await;
            let to_drop = this
                .update(cx, |this, cx| {
                    this.blur_task = None;
                    let mut drop_now = None;
                    if let Some(blurred) = blurred
                        && this.image.as_ref().is_some_and(|image| image.id == id)
                        && !(this.is_connected() && this.image_current)
                    {
                        this.blurred = Some(blurred);
                        // The tiny blurred snapshot replaces the full-resolution frame while
                        // disconnected or reconnecting, freeing both RAM and its GPU texture.
                        if let Some(old) = this.image.take() {
                            this.drawn_version = 0;
                            if let Some(window) = this.window {
                                drop_now = Some((window, old.into_images()));
                            } else {
                                this.stale.extend(old.into_images());
                            }
                            crate::memory::release_soon();
                        }
                    }
                    cx.notify();
                    drop_now
                })
                .ok()
                .flatten();
            if let Some((window, old)) = to_drop {
                let _ = window.update(cx, |_, window, _| {
                    for image in old {
                        let _ = window.drop_image(image);
                    }
                });
            }
        }));
    }

    /// After a new pane size has settled, ask an RDP server to follow it.
    fn follow_pane(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.fit_desktop || self.protocol != Protocol::Rdp || !self.is_connected() || self.pane.get().is_none() {
            return;
        }
        let (width, height, scale) = self.desired_size(window);
        if self.requested == Some((width, height)) || self.resize.is_some() {
            return;
        }
        self.resize = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RESIZE_SETTLE).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.resize = None;
                let now = this.desired_size(window);
                if (now.0, now.1) == (width, height) {
                    this.requested = Some((width, height));
                    this.send(DesktopInput::Resize { width, height, scale_percent: scale });
                } else {
                    this.follow_pane(window, cx);
                }
            });
        }));
    }

    /// The picture, placed by the scaling option, with a thin outline where it starts and
    /// ends. The pane around it is darker, so the desktop's edge reads at a glance.
    /// `framed`: fitted inside the window (not full screen), the picture floats on the pane
    /// with a margin, rounded corners and a soft shadow, like a framed image, instead of
    /// running into bands of another color.
    fn render_picture(&self, outline: gpui::Hsla, framed: bool, dark: bool, cx: &mut Context<Self>) -> AnyElement {
        let image = if self.is_connected() && self.image_current {
            self.image.clone().map(Shown::Live)
        } else {
            self.blurred.clone().map(Shown::Blurred)
        };
        let (w, h) = self.remote_size;
        let pane = self.pane.clone();
        let placement = self.placement.clone();
        let pointer = self.pointer.clone();
        let scaling = self.options.scaling;
        let (focus, view) = (self.focus.clone(), cx.entity());
        canvas(
            move |bounds, window, _| {
                let before = pane.replace(Some((bounds, window.scale_factor())));
                // The toolbar was laid out for the width before: again if it shows more or less now.
                if before.is_none_or(|(before, _)| toolbar::room(before.size.width) != toolbar::room(bounds.size.width)) {
                    window.request_animation_frame();
                }
            },
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, view), cx);
                let Some(image) = image else { return };
                if w == 0 || h == 0 {
                    return;
                }
                let scale = window.scale_factor();
                let bounds = if framed { bounds.inset(px(FRAME_MARGIN)) } else { bounds };
                // One remote pixel per device pixel.
                let natural = size(px(w as f32 / scale), px(h as f32 / scale));
                let shown = match scaling {
                    Scaling::Fit => {
                        let fit = (f32::from(bounds.size.width) / f32::from(natural.width))
                            .min(f32::from(bounds.size.height) / f32::from(natural.height));
                        size(natural.width * fit, natural.height * fit)
                    }
                    Scaling::Stretch => bounds.size,
                    Scaling::Actual => natural,
                };
                let origin = match scaling {
                    // Larger than the pane: it pans with the pointer, so moving to an edge
                    // shows that edge. Smaller: centered.
                    Scaling::Actual => {
                        let at = pointer.get().unwrap_or(bounds.center());
                        let axis = |shown: Pixels, room: Pixels, start: Pixels, at: Pixels| {
                            if shown <= room {
                                start + (room - shown) / 2.
                            } else {
                                let t = (f32::from(at - start) / f32::from(room)).clamp(0., 1.);
                                start - (shown - room) * t
                            }
                        };
                        point(
                            axis(shown.width, bounds.size.width, bounds.origin.x, at.x),
                            axis(shown.height, bounds.size.height, bounds.origin.y, at.y),
                        )
                    }
                    // Framed, it hangs just under the toolbar, the room left over below it, so the
                    // toolbar doesn't float over an empty band; full screen, it is centered.
                    _ if framed => point(bounds.origin.x + (bounds.size.width - shown.width) / 2., bounds.origin.y),
                    _ => point(
                        bounds.origin.x + (bounds.size.width - shown.width) / 2.,
                        bounds.origin.y + (bounds.size.height - shown.height) / 2.,
                    ),
                };
                let rect = Bounds { origin: point(origin.x.round(), origin.y.round()), size: shown };
                placement.set(Some(Placement {
                    bounds: rect,
                    remote_per_px: (w as f32 / f32::from(shown.width), h as f32 / f32::from(shown.height)),
                    zoom: f32::from(shown.width) * scale / w as f32 * 100.,
                }));
                let radius = if framed { px(FRAME_RADIUS) } else { px(0.) };
                if framed {
                    // Two soft layers rather than one hard edge: a tight contact shadow and a
                    // wide ambient one.
                    let shade = |alpha: f32, y: f32, blur: f32| gpui::BoxShadow {
                        // Restrained on a light backdrop; on a dark one it needs more to show.
                        color: gpui::black().opacity(if dark { alpha * 2.5 } else { alpha * 0.75 }),
                        offset: point(px(0.), px(y)),
                        blur_radius: px(blur),
                        spread_radius: px(0.),
                        inset: false,
                    };
                    window.paint_drop_shadows(rect, Corners::all(radius), &[shade(0.08, 1., 2.), shade(0.10, 6., 20.)]);
                }
                match image {
                    Shown::Live(tiles) => tiles.paint(rect, radius, window),
                    Shown::Blurred(image) => {
                        let _ = window.paint_image(rect, rect, Corners::all(radius), image, 0, false);
                    }
                }
                // Just outside the picture, so it covers none of the desktop.
                let edge = if framed { radius + px(1.) } else { px(0.) };
                window.paint_quad(gpui::outline(rect.dilate(px(1.)), outline, gpui::BorderStyle::Solid).corner_radii(Corners::all(edge)));
            },
        )
        .size_full()
        .into_any_element()
    }

    /// The pointer moved over the pane: pan a desktop larger than it, and in full screen bring
    /// the toolbar out at the top edge or put it away well below.
    fn track_pointer(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer.set(Some(event.position));
        if self.options.scaling == Scaling::Actual && self.overflows() {
            cx.notify();
        }
        if window.is_fullscreen() {
            let top = self.pane.get().map_or(px(0.), |(bounds, _)| bounds.origin.y);
            let y = f32::from(event.position.y - top);
            let out = if y <= REVEAL_EDGE { true } else if y > HIDE_BELOW { false } else { self.toolbar_out };
            if out != self.toolbar_out {
                self.toolbar_out = out;
                cx.notify();
            }
        }
    }

    /// The desktop at actual size is larger than the pane.
    fn overflows(&self) -> bool {
        let Some((bounds, scale)) = self.pane.get() else { return false };
        let (w, h) = self.remote_size;
        w as f32 / scale > f32::from(bounds.size.width) || h as f32 / scale > f32::from(bounds.size.height)
    }

    fn render_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = cx.global::<Appearance>().app;
        let card = |title: String, body: AnyElement, actions: Vec<AnyElement>| {
            dialog_card(title, body, actions, p).max_w_full().into_any_element()
        };
        let text = |s: String| dialog_text(s, p);
        let mono = |s: String| dialog_mono(s, p);
        let protocol = self.protocol.label();
        let host = self.host.clone();
        if let Some(prompt) = &self.prompt {
            return Some(match prompt {
                ActivePrompt::SignIn { user, password, remember, error, .. } => {
                    let ticked = *remember;
                    card(
                        format!("Sign in to {host}"),
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(text(format!("Remote desktop ({protocol}) · {}", self.target)))
                            .when_some(user.clone(), |el, user| el.child(Input::new(&user)))
                            .child(password_input(password, p))
                            .when(!crate::policy::current().disable_saved_passwords, |el| {
                                let view = cx.entity().downgrade();
                                el.child(crate::ui::widgets::labeled_checkbox("rd-remember", "Remember in vault", ticked, p, move |clicked, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        if let Some(ActivePrompt::SignIn { remember, .. }) = this.prompt.as_mut() {
                                            *remember = !*remember;
                                        }
                                        // A click returns to the field; Space keeps the Tab position.
                                        if clicked {
                                            this.focus_prompt(window, cx);
                                        }
                                        cx.notify();
                                    });
                                }))
                            })
                            .into_any_element(),
                        // A wrong password shows beside the buttons, so they don't move.
                        crate::ui::widgets::actions_with_error(
                            error.clone(),
                            vec![
                                button("rd-cancel", "Cancel", ButtonKind::Ghost, p)
                                    .on_click(cx.listener(|this, _, window, cx| this.answer_sign_in(false, window, cx)))
                                    .into_any_element(),
                                button("rd-sign-in", "Sign in", ButtonKind::Primary, p)
                                    .on_click(cx.listener(|this, _, window, cx| this.answer_sign_in(true, window, cx)))
                                    .into_any_element(),
                            ],
                            p,
                        ),
                    )
                }
                ActivePrompt::Certificate { fingerprint, previous, .. } => {
                    let changed = previous.is_some();
                    let body = if changed {
                        "This remote desktop presented a different certificate than the one you trusted. Windows renews its own certificate now and then, but this can also mean someone is intercepting the connection. Check with the server's administrator before trusting the new one."
                    } else {
                        "First connection to this remote desktop. Check that this certificate fingerprint matches the server's before trusting it."
                    };
                    card(
                        if changed { format!("{host}'s certificate changed") } else { format!("Trust {host}'s certificate?") },
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(text(body.into()))
                            .when_some(previous.clone(), |el, previous| {
                                el.child(text("Trusted until now:".into())).child(mono(previous)).child(text("Presented now:".into()))
                            })
                            .child(mono(fingerprint.clone()))
                            .into_any_element(),
                        vec![
                            button("rd-distrust", "Don't connect", ButtonKind::Ghost, p)
                                .on_click(cx.listener(|this, _, window, cx| this.answer_certificate(false, window, cx)))
                                .into_any_element(),
                            button(
                                "rd-trust",
                                if changed { "Trust the new certificate" } else { "Trust and connect" },
                                if changed { ButtonKind::Danger } else { ButtonKind::Primary },
                                p,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.answer_certificate(true, window, cx)))
                            .into_any_element(),
                        ],
                    )
                }
            });
        }
        match &self.status {
            Status::Connected => None,
            Status::Connecting => Some(card(
                format!("Connecting to {host}…"),
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(spinner("rd-connecting", 16., p.brand))
                    // A long address wraps instead of running off the card.
                    .child(div().flex_1().min_w_0().child(text(format!("Remote desktop ({protocol}) · {}", self.target))))
                    .into_any_element(),
                vec![],
            )),
            // No actions: the unlock popover beside it has them, and either answer ends this.
            Status::Disconnected(_) if self.waiting_for_vault => Some(card(
                "Waiting for the vault".into(),
                text(format!(
                    "{host}'s password is saved in your vault. Unlock it to connect, or go on without it and type the password."
                )),
                vec![],
            )),
            Status::Disconnected(reason) if self.waiting_for_ssh => Some(card(
                format!("{host}'s SSH session isn't connected"),
                text(reason.clone()),
                vec![
                    button("rd-edit", "Edit host", ButtonKind::Ghost, p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DesktopViewEvent::EditHost)))
                        .into_any_element(),
                    button("rd-open-ssh", "Connect SSH", ButtonKind::Primary, p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DesktopViewEvent::OpenSsh)))
                        .into_any_element(),
                ],
            )),
            Status::Disconnected(reason) => Some(card(
                "Disconnected".into(),
                text(reason.clone()),
                vec![
                    button("rd-edit", "Edit host", ButtonKind::Ghost, p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DesktopViewEvent::EditHost)))
                        .into_any_element(),
                    button("rd-reconnect", "Reconnect", ButtonKind::Primary, p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DesktopViewEvent::Reconnect)))
                        .into_any_element(),
                ],
            )),
        }
    }
}

/// Whether gpui folds Shift into `key` (`!` for Shift+1) and then reports Shift as not held.
/// Letters and named keys keep it.
fn folds_shift(key: &str) -> bool {
    let mut chars = key.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if !c.is_alphabetic())
}

/// Text typed goes to the desktop once the platform has composed it. Nothing is drawn of what an
/// IME is still composing: a desktop doesn't say where its cursor is.
impl EntityInputHandler for DesktopView {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, window: &mut Window, _: &mut Context<Self>) {
        if self.focus.is_focused(window) {
            self.type_text(text);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    /// By the pointer, where a click last put the desktop's cursor, or at the pane's bottom left.
    fn bounds_for_range(&mut self, _: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let at = self.pointer.get().unwrap_or_else(|| point(bounds.left(), bounds.bottom() - px(40.)));
        Some(Bounds::new(at, size(px(1.), px(20.))))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.accepts_input()
    }
}

/// What the pane draws: the live picture, or a blurred snapshot of it while not connected.
enum Shown {
    Live(TiledImage),
    Blurred(Arc<RenderImage>),
}

/// The blurred snapshot of `image` drawn while the desktop isn't live.
fn blurred_image(image: &TiledImage) -> Option<Arc<RenderImage>> {
    let buffer = image.assemble()?;
    Some(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(blurred_snapshot(&buffer))])))
}

/// Downsample before blurring: text becomes unreadable while the desktop's broad shapes
/// remain, without retaining another full-resolution frame or blurring every repaint.
fn blurred_snapshot(buffer: &image::RgbaImage) -> image::RgbaImage {
    let width = buffer.width().clamp(1, 160);
    let height = ((buffer.height() as f64 * width as f64 / buffer.width().max(1) as f64).round() as u32).max(1);
    let small = image::imageops::resize(buffer, width, height, image::imageops::FilterType::Triangle);
    image::imageops::blur(&small, 5.)
}

fn button_of(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        _ => None,
    }
}

/// The room around a fitted picture, and its corners.
const FRAME_MARGIN: f32 = 12.;
const FRAME_RADIUS: f32 = 6.;

impl Render for DesktopView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_image(window);
        self.prepare_blurred_image(cx);
        self.follow_pane(window, cx);
        self.refresh_capture(window, cx);
        let card = self.render_card(cx);
        let app = cx.global::<Appearance>().app;
        let input = self.accepts_input();
        let dimmed = card.is_some() && (self.image.is_some() || self.blurred.is_some());
        let fullscreen = window.is_fullscreen();
        if !fullscreen {
            self.toolbar_out = false;
        }
        // Pure white or black at low strength: a tinted edge would pick up the pane's color.
        let outline = if app.dark { gpui::white().opacity(0.12) } else { gpui::black().opacity(0.10) };
        let framed = !fullscreen && self.options.scaling == Scaling::Fit;
        // The pane: in dark themes the terminal's own background, so a desktop sits in the same
        // surface as a terminal; in light ones the app's, with a neutral backdrop under the
        // picture so a dark desktop doesn't float on white.
        let surface = if app.dark { cx.global::<Appearance>().term.background_hsla() } else { app.background };
        let toolbar = self.render_toolbar(fullscreen, window, cx);
        let picture = div()
            .id("remote-desktop-picture")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            // Framed, the picture sits on the pane (dark) or a faint neutral backdrop (light);
            // filling the pane (full screen, actual size, stretched), anything around it is
            // darker so its edge shows.
            .map(|el| match (framed, app.dark) {
                (true, true) => el,
                (true, false) => el.bg(gpui::black().opacity(0.05)),
                (false, true) => el.bg(gpui::black().opacity(0.35)),
                (false, false) => el.bg(gpui::black().opacity(0.06)),
            })
            .on_mouse_move(cx.listener(Self::track_pointer))
            .when(input, |el| {
                el.on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Right, cx.listener(Self::mouse_up))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_scroll(cx.listener(Self::scroll))
            })
            // View only: a click still gives the pane the keyboard (for the toolbar's keys).
            .when(!input, |el| {
                el.on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if this.prompt.is_none() {
                        window.focus(&this.focus, cx);
                    }
                }))
            })
            .child(div().absolute().inset_0().when(dimmed, |el| el.opacity(0.35)).child(self.render_picture(outline, framed, app.dark, cx)))
            .when_some(card, |el, card| el.child(div().absolute().inset_0().p(px(16.)).flex().items_center().justify_center().child(card)));
        div()
            .id("remote-desktop")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_action(cx.listener(|this, _: &SendTab, window, cx| this.send_tab(false, window, cx)))
            .on_action(cx.listener(|this, _: &SendBackTab, window, cx| this.send_tab(true, window, cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when(!fullscreen, |el| el.rounded(app.corner(crate::ui::widgets::ISLAND_RADIUS - 1.)))
            .overflow_hidden()
            .bg(surface)
            .font_family(app.font_family)
            // In full screen the toolbar floats over the desktop, drawn after it.
            .map(|el| if fullscreen { el.child(picture).child(toolbar) } else { el.child(toolbar).child(picture) })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod window_tests {
    use super::*;
    use crate::ui::terminal_view::headless;

    #[test]
    fn typing_clears_the_sign_in_error() {
        // Typing in either field.
        for in_password in [false, true] {
            let build = |window: &mut Window, cx: &mut Context<DesktopView>| {
                DesktopView::new(Protocol::Rdp, "web01".into(), "web01:3389".into(), window, cx)
            };
            headless::in_window(900., build, move |window, view, cx| {
                let (reply, _answer) = oneshot::channel();
                let error = Some("Wrong user name or password.".into());
                let prompt = DesktopPrompt::SignIn { user: None, needs_user: true, error, reply };
                cx.update_window(window, |_, window, cx| view.update(cx, |this, cx| this.show_prompt(prompt, window, cx))).unwrap();
                let shown = |cx: &gpui::App| match &view.read(cx).prompt {
                    Some(ActivePrompt::SignIn { user, password, error, .. }) => {
                        (if in_password { password.clone() } else { user.clone().unwrap() }, error.is_some())
                    }
                    _ => panic!("no question"),
                };
                let (input, wrong) = shown(cx);
                assert!(wrong);
                input.update(cx, |_, cx| cx.emit(InputEvent::Change));
                assert!(!shown(cx).1);
            });
        }
    }

    /// Side by side in Split View, the toolbar's last buttons used to run off its end.
    #[test]
    fn the_toolbar_fits_narrow_panes() {
        for width in [250., 439., 440., 560., 779., 780., 1200.] {
            let build = |window: &mut Window, cx: &mut Context<DesktopView>| {
                let mut view = DesktopView::new(Protocol::Rdp, "web01".into(), "web01:3389".into(), window, cx);
                view.remote_size = (1920, 1080);
                view
            };
            headless::in_window(width, build, move |window, _, cx| {
                // The first frame measured the pane. Full screen is the last button.
                headless::draw(window, cx);
                headless::click(window, gpui::point(px(width - 18.), px(20.)), cx);
                assert!(cx.update_window(window, |_, window, _| window.is_fullscreen()).unwrap(), "at {width}");
            });
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::blurred_snapshot;
    use image::{Rgba, RgbaImage};

    #[test]
    fn disconnected_snapshot_removes_fine_detail_and_preserves_shape() {
        let original = RgbaImage::from_fn(640, 400, |x, _| {
            let value = if x % 4 < 2 { 0 } else { 255 };
            Rgba([value, value, value, 255])
        });
        let blurred = blurred_snapshot(&original);
        assert_eq!(blurred.dimensions(), (160, 100));
        // Sharp black/white detail becomes a soft gray field, rather than just dimming it.
        assert!(blurred.pixels().all(|p| (80..=175).contains(&p[0]) && p[3] == 255));
        assert_eq!(original.get_pixel(0, 0)[0], 0);
        assert_eq!(original.get_pixel(2, 0)[0], 255);
    }

    #[test]
    fn disconnected_snapshot_preserves_small_solid_frames() {
        let original = RgbaImage::from_pixel(16, 8, Rgba([40, 90, 130, 255]));
        let blurred = blurred_snapshot(&original);
        assert_eq!(blurred.dimensions(), original.dimensions());
        assert!(blurred.pixels().all(|p| p.0.into_iter().zip([40u8, 90, 130, 255]).all(|(a, b)| a.abs_diff(b) <= 1)));
    }

    #[test]
    fn a_tiled_picture_blurs_like_the_whole_screen() {
        use super::{TiledImage, blurred_image};
        use crate::desktop::tiles::{Grid, TileUpdate};
        let original =
            RgbaImage::from_fn(1280, 720, |x, y| Rgba([(x % 251) as u8, (y % 241) as u8, ((x ^ y) % 256) as u8, 255]));
        let grid = Grid::new(1280, 720);
        let tiles = (0..grid.len()).map(|index| (index, grid.cut(original.as_raw(), index))).collect();
        let mut image = None;
        TiledImage::apply(&mut image, TileUpdate { grid, all: true, tiles });
        let blurred = blurred_image(image.as_ref().unwrap()).unwrap();
        assert_eq!(blurred.as_bytes(0).unwrap(), blurred_snapshot(&original).as_raw().as_slice());
        assert_eq!((blurred.size(0).width.0, blurred.size(0).height.0), (160, 90));
    }
}
