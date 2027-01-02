//! Komando's windows. Any number can be open, all alike: each shows the shared sidebar and
//! every Session with its tabs, and has a view of its own (`WindowState`): the Session it
//! shows, its split, its page, sidebar, dialogs and menus.
//!
//! One `Workspace` draws them all. Its `w` is the state of the window it is working for now;
//! the others' are parked. Everything that comes into the Workspace from a window (a render,
//! an event, an action, a callback bound to a window) calls `enter` with that window first,
//! which swaps its state in, so the rest of the code reads `self.w` as "this window's".
//!
//! A Session is drawn live in one window at a time (see `Sessions`): another window that has
//! it selected shows a placeholder card in its place, and claims it once the window drawing
//! it stops (`sync_claims`). A Session dragged out of a window, or moved with "Move to new
//! window", goes to another window, or to a new one.

use super::*;
use crate::model::{SavedWindow, SavedWindowState};
use gpui::{
    AnyWindowHandle, Bounds, DispatchPhase, FileDropEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollEvent, WeakEntity, WindowBounds, WindowId, WindowOptions, canvas, point,
};

/// How far the pointer has to leave the window, while a tab or a sidebar row is dragged,
/// before letting go there moves its Session to another window.
const TEAR_OFF_MARGIN: f32 = 8.;
/// Where a new window opens from the one it was opened from.
const NEW_WINDOW_OFFSET: f32 = 32.;
/// The smallest a Komando window can be made.
pub(crate) const MIN_WINDOW_SIZE: gpui::Size<Pixels> = gpui::Size { width: px(720.), height: px(420.) };

/// A tab, or a sidebar row with Sessions, held outside the window: where letting go would put
/// its Session.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct TearOff {
    pub session: usize,
    /// The pointer, on screen.
    pub screen: Point<Pixels>,
}

/// What each Komando window has of its own.
pub(super) struct WindowState {
    pub id: WindowId,
    pub handle: AnyWindowHandle,
    pub page: Page,
    /// The sidebar list (virtual: only rows in view are built) and the rows it was built for.
    pub sidebar_list: ListState,
    pub sidebar_rows: Vec<SidebarRow>,
    /// Snapshot of standalone shells and serial items for the current sidebar frame so each
    /// visible row indexes into it in O(1) instead of recomputing per row.
    pub sidebar_shells: Vec<LocalShell>,
    pub sidebar_serial: Vec<Arc<serial_ports::SerialItem>>,
    /// The sidebar is near its narrowest: rows offer fewer buttons on hover.
    pub sidebar_compact: bool,
    /// The sidebar's width as last drawn, for what fits in its rows.
    pub sidebar_width_px: f32,
    /// The sidebar as a view of its own (see `sidebar::SidebarView`), made when first drawn.
    pub sidebar_view: Option<Entity<sidebar::SidebarView>>,
    /// The title bar's signal bars while a connection searches.
    pub searching_bars: Entity<crate::ui::widgets::SearchingBars>,
    /// What the sidebar was last drawn from, for the tests to compare with what it should show.
    #[cfg(test)]
    pub sidebar_drawn: Option<String>,
    /// Keyboard use of the sidebar (see `nav.rs`).
    pub nav: nav::NavState,
    /// Navigation visibility; the title-bar toggle stays available when hidden.
    pub sidebar_visible: bool,
    pub sidebar_resizing: bool,
    /// The hidden sidebar floated out over the Sessions (Expand sidebar on hover).
    pub sidebar_peek: bool,
    /// A pending open (`true`) or close of `sidebar_peek`, canceled by dropping it.
    pub sidebar_peek_timer: Option<(bool, gpui::Task<()>)>,
    /// The floated-out sidebar is sliding back; drawn until this finishes.
    pub sidebar_peek_closing: Option<gpui::Task<()>>,
    /// Follows the pointer outside the window while the sidebar is out.
    pub sidebar_peek_watch: Option<gpui::Task<()>>,
    /// The menu behind the title bar's ☰ button.
    pub main_menu: crate::ui::popup::Popup,
    /// The menu of the + after the title bar's tabs.
    pub tab_menu: crate::ui::popup::Popup,
    /// The + menu was open when the button was pressed: the click only closes it.
    pub tab_menu_open_at_press: bool,
    /// The tabs that fit in the title bar, and the panel of all of them.
    pub tab_strip: tab_strip::TabStrip,
    /// A menu of the host form's Sessions page: Add session's, or a session's ⋯.
    pub form_menu: crate::ui::popup::Popup,
    /// That menu was open when its button was pressed: the click only closes it.
    pub form_menu_open_at_press: bool,
    /// The ☰ menu was open when the mouse went down on its button. The press itself closes
    /// the menu (it is a click outside it), so the click that follows must not reopen it.
    pub main_menu_open_at_press: bool,
    /// The active Session's Port Forwards, out of the session strip.
    pub forwards_menu: crate::ui::popup::Popup,
    /// The Session whose forwards the menu shows.
    pub forwards_menu_session: Option<usize>,
    /// Presentation mode is on, with what to put back when it ends.
    pub presentation: Option<main_menu::Presentation>,
    /// The master password popover, out of the sidebar's vault row.
    pub unlock: Option<UnlockState>,
    /// Where a sidebar item being dragged would land.
    pub drop_target: Option<DropTarget>,
    /// A tab or a sidebar row held outside the window, to move its Session to another one.
    pub tear_off: Option<TearOff>,
    pub native_drag: Option<crate::platform::DragPreview>,
    /// The terminal pane's size, as last laid out. A new Session's shell starts at this size
    /// instead of a guess, so it isn't resized (and repainted) straight after it starts.
    pub pane_size: Option<session::GridSize>,
    pub overlay: Option<Overlay>,
    pub toast: Option<(SharedString, Instant)>,
    pub focus: FocusHandle,
    /// The keyboard while a question (`Overlay::Confirm`) is on screen, given to it as it opens.
    pub question: FocusHandle,
    pub question_open: bool,
    /// The divider between the two panes of a split is being dragged.
    pub split_resizing: bool,
    /// The window's place on screen as last drawn, to find the window a tab is let go over.
    pub bounds: Bounds<Pixels>,
    /// Where the window is, and whether it is maximized or full screen, as of its last move
    /// or resize: Restore tabs on start reopens it there.
    pub window_bounds: WindowBounds,
    /// It was the last window, and it closed: its state stays (Restore tabs on start keeps
    /// it) until another window opens and takes its place.
    pub closed: bool,
    pub _subscriptions: Vec<Subscription>,
}

impl WindowState {
    pub fn new(window: &mut Window, sidebar_visible: bool, cx: &mut Context<Workspace>) -> Self {
        // The keyboard shortcuts work before anything in the window is clicked.
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            id: window.window_handle().window_id(),
            handle: window.window_handle(),
            page: Page::Sessions,
            sidebar_list: ListState::new(0, ListAlignment::Top, px(240.)),
            sidebar_rows: vec![],
            sidebar_shells: vec![],
            sidebar_serial: vec![],
            sidebar_compact: false,
            sidebar_width_px: SIDEBAR_WIDTH,
            sidebar_view: None,
            searching_bars: cx.new(|_| crate::ui::widgets::SearchingBars),
            #[cfg(test)]
            sidebar_drawn: None,
            nav: nav::NavState::new(cx),
            sidebar_visible,
            sidebar_resizing: false,
            sidebar_peek: false,
            sidebar_peek_timer: None,
            sidebar_peek_closing: None,
            sidebar_peek_watch: None,
            main_menu: Default::default(),
            tab_menu: Default::default(),
            tab_menu_open_at_press: false,
            tab_strip: Default::default(),
            form_menu: Default::default(),
            form_menu_open_at_press: false,
            main_menu_open_at_press: false,
            forwards_menu: Default::default(),
            forwards_menu_session: None,
            presentation: None,
            unlock: None,
            drop_target: None,
            tear_off: None,
            native_drag: None,
            pane_size: None,
            overlay: None,
            toast: None,
            focus,
            question: cx.focus_handle(),
            question_open: false,
            split_resizing: false,
            bounds: window.bounds(),
            window_bounds: window.window_bounds(),
            closed: false,
            _subscriptions: vec![],
        }
    }
}

/// `cx.listener`, `cx.subscribe_in` and `cx.defer_in` for the Workspace that `enter` the
/// window their callback comes from first, so it works on that window's state.
pub(super) trait EnterWindow {
    fn listener_in<E: ?Sized>(
        &self,
        f: impl Fn(&mut Workspace, &E, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static;

    fn subscribe_entered<T, Evt: 'static>(
        &mut self,
        emitter: &Entity<T>,
        window: &Window,
        f: impl FnMut(&mut Workspace, &Entity<T>, &Evt, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Subscription
    where
        T: 'static + gpui::EventEmitter<Evt>;

    fn defer_entered(&mut self, window: &Window, f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static);
}

impl EnterWindow for Context<'_, Workspace> {
    fn listener_in<E: ?Sized>(
        &self,
        f: impl Fn(&mut Workspace, &E, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        self.listener(move |this, event, window, cx| {
            this.enter(window, cx);
            f(this, event, window, cx)
        })
    }

    fn subscribe_entered<T, Evt: 'static>(
        &mut self,
        emitter: &Entity<T>,
        window: &Window,
        mut f: impl FnMut(&mut Workspace, &Entity<T>, &Evt, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Subscription
    where
        T: 'static + gpui::EventEmitter<Evt>,
    {
        // Pinned to `window`: gpui's `subscribe_in` would run it in whichever window drew the
        // Workspace last.
        crate::ui::subscribe_in_window(self, emitter, window, move |this, emitter, event, window, cx| {
            this.enter(window, cx);
            f(this, emitter, event, window, cx)
        })
    }

    fn defer_entered(&mut self, window: &Window, f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) {
        // Pinned to `window`, as `subscribe_entered` is: gpui's `defer_in` runs in whichever
        // window drew the Workspace last.
        let handle = window.window_handle();
        let ws = self.weak_entity();
        self.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = ws.update(cx, |this, cx| {
                    this.enter(window, cx);
                    f(this, window, cx)
                });
            });
        });
    }

}

/// `update_in` on the Workspace from a task spawned in a window, entering that window first.
pub(super) trait UpdateEntered {
    fn update_entered<R>(
        &self,
        cx: &mut gpui::AsyncWindowContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> anyhow::Result<R>;
}

impl UpdateEntered for WeakEntity<Workspace> {
    fn update_entered<R>(
        &self,
        cx: &mut gpui::AsyncWindowContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> anyhow::Result<R> {
        self.update_in(cx, |this, window, cx| {
            this.enter(window, cx);
            f(this, window, cx)
        })
    }
}

/// A menu entry that runs `run` on the Workspace in the window the menu is open in.
pub(super) fn menu_item(
    label: impl Into<String>,
    icon: Option<&str>,
    view: &WeakEntity<Workspace>,
    run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> PopupMenuItem {
    crate::ui::popup::item(label, icon, view, move |this, window, cx| {
        this.enter(window, cx);
        run(this, window, cx)
    })
}

impl Workspace {
    /// Work for `window` from now on: its state becomes `self.w`, and the Sessions' current
    /// view its. Called first by everything that comes into the Workspace from a window. A
    /// window that isn't a Komando window (none is open yet) changes nothing.
    pub(super) fn enter(&mut self, window: &Window, _cx: &mut App) {
        let id = window.window_handle().window_id();
        if self.w.id != id {
            let Some(index) = self.parked.iter().position(|state| state.id == id) else { return };
            let state = self.parked.swap_remove(index);
            let left = std::mem::replace(&mut self.w, state);
            self.parked.push(left);
        }
        if self.sessions.current() != Some(id) {
            self.sessions.set_current(id);
        }
    }

    /// The state of the window `window` (whichever is current).
    pub(super) fn state_for(&mut self, window: &Window) -> &mut WindowState {
        let id = window.window_handle().window_id();
        match self.parked.iter().position(|state| state.id == id) {
            Some(index) if self.w.id != id => &mut self.parked[index],
            _ => &mut self.w,
        }
    }

    /// The menus' places in the window they are open in (see `Popup::open`).
    pub(super) fn main_menu_of<'a>(&'a mut self, window: &Window) -> &'a mut crate::ui::popup::Popup {
        &mut self.state_for(window).main_menu
    }

    pub(super) fn tab_menu_of<'a>(&'a mut self, window: &Window) -> &'a mut crate::ui::popup::Popup {
        &mut self.state_for(window).tab_menu
    }

    pub(super) fn form_menu_of<'a>(&'a mut self, window: &Window) -> &'a mut crate::ui::popup::Popup {
        &mut self.state_for(window).form_menu
    }

    pub(super) fn forwards_menu_of<'a>(&'a mut self, window: &Window) -> &'a mut crate::ui::popup::Popup {
        &mut self.state_for(window).forwards_menu
    }

    /// A window's state, current or parked.
    pub(super) fn state_of(&mut self, id: WindowId) -> Option<&mut WindowState> {
        if self.w.id == id {
            return Some(&mut self.w);
        }
        self.parked.iter_mut().find(|state| state.id == id)
    }

    /// Every window's state, the current one first.
    pub(super) fn states(&self) -> impl Iterator<Item = &WindowState> {
        std::iter::once(&self.w).chain(self.parked.iter())
    }

    pub(super) fn states_mut(&mut self) -> impl Iterator<Item = &mut WindowState> {
        std::iter::once(&mut self.w).chain(self.parked.iter_mut())
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn window_count(&self) -> usize {
        1 + self.parked.len()
    }

    pub(super) fn handle_of(&self, id: WindowId) -> Option<AnyWindowHandle> {
        self.states().find(|state| state.id == id).map(|state| state.handle)
    }

    /// The window last brought to the front, which later launches, tray clicks and
    /// notification clicks bring forward.
    pub(super) fn recent_window(&self) -> AnyWindowHandle {
        self.last_active.and_then(|id| self.handle_of(id)).unwrap_or(self.w.handle)
    }

    /// Run `f` on the Workspace in window `id` (in the window last brought to the front, if
    /// that one has closed), after the update now under way.
    pub(super) fn defer_in_window(
        &self,
        id: WindowId,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let handle = self.handle_of(id).unwrap_or_else(|| self.recent_window());
        let ws = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = ws.update(cx, |this, cx| {
                    this.enter(window, cx);
                    f(this, window, cx)
                });
            });
        });
    }

    /// Whether any window's master password popover is open.
    pub(super) fn unlock_asked(&self) -> bool {
        self.states().any(|state| state.unlock.is_some())
    }

    /// Whether any window is in Presentation mode: its larger terminal font is everyone's.
    pub(super) fn any_presentation(&self) -> bool {
        self.states().any(|state| state.presentation.is_some())
    }

    /// Set up `window`, just opened, as a Komando window: its own state, its view of the
    /// Sessions, and what follows its activation, appearance and closing.
    pub(super) fn register_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        let mut state = WindowState::new(window, !self.settings.sidebar_auto_hide, cx);
        state._subscriptions = self.window_subscriptions(window, cx);
        if self.w.closed {
            // The last window closed while Komando stayed open (in the notification area):
            // the new one takes its place, and what that window drew is free to draw.
            self.sessions.remove_window(self.w.id);
            self.w = state;
        } else {
            self.parked.push(state);
        }
        self.sessions.add_window(id);
        let dark = self.app_dark(window);
        self.style_window(window, dark);
        self.window_count_changed(cx);
    }

    /// What follows a window: its activation and appearance, and its closing.
    pub(super) fn window_subscriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Subscription> {
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.enter(window, cx);
            if window.is_window_active() {
                let id = window.window_handle().window_id();
                this.last_active = Some(id);
                this.activation_order.retain(|&window| window != id);
                this.activation_order.push(id);
                // Its fields may be another window's, or those of one closed since.
                if matches!(this.w.page, Page::Settings(_)) {
                    this.ensure_settings_controls(window, cx);
                }
                this.follow_active_window(window, cx);
            }
        });
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.enter(window, cx);
            this.apply_appearance(window, cx);
        });
        // What had the keyboard is no longer drawn (a form's field on the page left, the button
        // of a closed card, a Session another window took). Left there, no shortcut would work,
        // Escape included.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            this.enter(window, cx);
            window.focus(&this.w.focus, cx);
            let drawn = this.active_entry().is_some_and(|entry| this.sessions.shown_elsewhere(entry.id()).is_none());
            if drawn && !this.modal_open(cx) {
                this.focus_active(window, cx);
            }
        });
        // Kept for Restore tabs on start, and written only when a window closes, Komando
        // quits or the tabs change: not on every frame of a drag.
        let bounds = cx.observe_window_bounds(window, |this, window, _| {
            this.state_for(window).window_bounds = window.window_bounds();
        });
        // Desktops shown here give back their picture's copy on this window's GPU while it
        // is still open. Closing a window ends nothing (see `window_closed`).
        let ws = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = ws.update(cx, |this, cx| {
                this.state_for(window).window_bounds = window.window_bounds();
                this.leave_desktops(window, cx)
            });
            true
        });
        vec![activation, appearance, focus_lost, bounds]
    }

    /// The window is about to close: its desktops' pictures leave its GPU memory.
    fn leave_desktops(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        let views: Vec<Entity<DesktopView>> = self
            .sessions
            .iter()
            .filter(|s| s.ui.bound == Some(id))
            .filter_map(|s| s.ui.view.desktop().cloned())
            .collect();
        for view in views {
            view.update(cx, |v, _| v.leave(window));
        }
    }

    /// A window closed. Nothing ends: its Sessions stay open, and the other windows can show
    /// them. Returns the window that takes over what was bound to it, if any is left.
    pub(super) fn window_closed(&mut self, id: WindowId) -> Option<AnyWindowHandle> {
        if self.w.id == id {
            let next = self
                .last_active
                .and_then(|recent| self.parked.iter().position(|state| state.id == recent))
                .or_else(|| (!self.parked.is_empty()).then_some(0));
            let Some(next) = next else {
                // The last one: its state and view stay for the saved tabs (see `closed`).
                self.w.closed = true;
                self.activation_order.clear();
                return None;
            };
            let state = self.parked.swap_remove(next);
            self.w = state;
        } else {
            self.parked.retain(|state| state.id != id);
        }
        self.sessions.remove_window(id);
        self.sessions.set_current(self.w.id);
        self.activation_order.retain(|&window| window != id);
        // What it waited for the Vault for: a Host to open or a form to save there go with it
        // (run in another window, they would open there unasked, or save that window's form);
        // the rest (a desktop to connect, a password to save) is still wanted, by this window.
        let here = self.w.id;
        self.pending.retain_mut(|(asked_in, job)| {
            if *asked_in != id {
                return true;
            }
            *asked_in = here;
            !matches!(job, Pending::Open { .. } | Pending::Form)
        });
        if self.last_active == Some(id) {
            self.last_active = Some(self.w.id);
        }
        Some(self.recent_window())
    }

    /// The window `closed` has closed and this one takes over what was bound to it: the
    /// Sessions whose views it drew (their events are handled here now) and, on Windows,
    /// the tray icon and the notifications.
    pub(super) fn adopt_window(&mut self, closed: WindowId, window: &mut Window, cx: &mut Context<Self>) {
        let orphans: Vec<usize> = self.sessions.iter().filter(|s| s.ui.bound == Some(closed)).map(|s| s.id()).collect();
        for id in orphans {
            self.bind_session(id, window, cx);
        }
        #[cfg(windows)]
        self.adopt_platform(closed, window, cx);
        self.window_count_changed(cx);
        cx.notify();
    }

    /// One window more or fewer.
    fn window_count_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_tray();
        cx.notify();
    }

    /// Minimize to tray (Windows) applies only while one window is open: closing one of
    /// several closes it, and the notification area holds only the last one.
    pub(super) fn sync_tray(&self) {
        #[cfg(windows)]
        if let Some(tray) = &self.tray {
            tray.set_enabled(self.settings.minimize_to_tray && self.window_count() == 1);
        }
    }

    /// On Windows, the tray icon and the notifications live on a window: when it closes,
    /// `window` takes them over, and a later launch brings `window` forward.
    #[cfg(windows)]
    fn adopt_platform(&mut self, closed: WindowId, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_active_window(window, cx);
        if self.platform_window != closed {
            return;
        }
        self.platform_window = window.window_handle().window_id();
        if self.tray.is_some() {
            // The old one first: both would put an icon in the notification area.
            self.tray = None;
            self.tray = crate::platform::Tray::new(window, self.settings.minimize_to_tray, !self.auxiliary);
            self.watch_close_to_tray(window, cx);
        }
        // Notifications already shown went with the closed window.
        self.notifications = None;
        self.start_notifications(window, cx);
    }

    /// The window just came to the front: on Windows, a later launch brings this one forward.
    fn follow_active_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if !self.auxiliary
            && self._activation.as_ref().is_none_or(|binding| !binding.is_on(window))
        {
            // The old binding goes first: both would answer a later launch.
            self._activation = None;
            self._activation = crate::platform::instance::WindowBinding::new(window, &self.data_dir)
                .map_err(|error| log::error!("Could not register the running window: {error:#}"))
                .ok();
        }
        let _ = (window, cx);
    }

    /// Before drawing a window: it claims the Sessions it displays that no window draws, and
    /// the Sessions it draws are bound to it (their focus, events and desktop pictures).
    pub(super) fn sync_claims(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let claimed = self.sessions.claim_displayed();
        let here = self.w.id;
        let unbound: Vec<usize> = self
            .sessions
            .displayed_in(here)
            .filter(|&id| self.sessions.get(id).is_some_and(|s| s.shown_in() == Some(here) && s.ui.bound != Some(here)))
            .collect();
        for &id in &unbound {
            self.bind_session(id, window, cx);
        }
        self.park_hidden_sessions(window, cx);
        // Its placeholder had no use for the keyboard, which stayed with the window.
        if claimed.iter().any(|id| self.sessions.active() == Some(*id)) && self.w.focus.is_focused(window) {
            cx.defer_entered(window, |this, window, cx| {
                if !this.modal_open(cx) {
                    this.focus_active(window, cx);
                }
            });
        }
        if !claimed.is_empty() || !unbound.is_empty() {
            // The window that drew it last shows its placeholder.
            cx.notify();
        }
    }

    /// Release off-screen render caches, GPU desktop textures, and excess File Browser caches
    /// for Sessions that are no longer displayed in any window.
    fn park_hidden_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = self.sessions.take_hidden();
        if hidden.is_empty() {
            return;
        }
        let here = self.w.id;
        let mut freed = false;
        for (id, old_window) in hidden {
            if self.sessions.is_displayed_anywhere(id) {
                continue;
            }
            let Some(entry) = self.sessions.get(id) else { continue };
            let (view, browser) = (entry.ui.view.clone(), entry.ui.browser.clone());
            match view {
                SessionView::Terminal(terminal) => {
                    terminal.update(cx, |v, _| v.release_render_caches());
                    freed = true;
                }
                SessionView::Desktop(desktop) => {
                    if old_window == here {
                        freed |= desktop.update(cx, |v, _| v.release_hidden(Some(window)));
                    } else if let Some(handle) = self.handle_of(old_window) {
                        let workspace = cx.entity().downgrade();
                        cx.defer(move |cx| {
                            if workspace.read_with(cx, |ws, _| ws.sessions.is_displayed_anywhere(id)).unwrap_or(true) {
                                return;
                            }
                            let _ = handle.update(cx, |_, window, cx| {
                                if desktop.update(cx, |v, _| v.release_hidden(Some(window))) {
                                    crate::memory::release_soon();
                                }
                            });
                        });
                    } else {
                        freed |= desktop.update(cx, |v, _| v.release_hidden(None));
                    }
                }
            }
            if let Some(browser) = browser {
                freed |= browser.update(cx, |b, _| b.release_hidden());
            }
        }
        if freed {
            crate::memory::release_soon();
        }
    }

    /// Bind Session `id`'s views and the Workspace's subscriptions to them to `window`: it is
    /// drawn there now. A desktop's picture leaves the window it was drawn in.
    pub(super) fn bind_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle().window_id();
        let Some(entry) = self.sessions.get(id) else { return };
        let (view, browser, before) = (entry.ui.view.clone(), entry.ui.browser.clone(), entry.ui.bound);
        match &view {
            SessionView::Terminal(terminal) => terminal.update(cx, |v, cx| v.bind(window, cx)),
            SessionView::Desktop(desktop) => {
                if let Some(old) = before.filter(|&old| old != here).and_then(|old| self.handle_of(old)) {
                    let desktop = desktop.clone();
                    cx.defer(move |cx| {
                        let _ = old.update(cx, |_, window, cx| desktop.update(cx, |v, _| v.leave(window)));
                    });
                }
                desktop.update(cx, |v, cx| v.bind(window, cx));
            }
        }
        if let Some(browser) = &browser {
            browser.update(cx, |b, cx| b.bind(window, cx));
        }
        let subscription = self.subscribe_view(id, &view, window, cx);
        let browser_subscription = browser.map(|browser| Self::subscribe_browser(id, &browser, window, cx));
        if let Some(entry) = self.sessions.get_mut(id) {
            entry.ui._subscription = subscription;
            entry.ui._browser_subscription = browser_subscription;
            entry.ui.bound = Some(here);
        }
    }

    /// The Workspace's subscription to a Session's terminal or desktop, in `window`.
    fn subscribe_view(&self, id: usize, view: &SessionView, window: &Window, cx: &mut Context<Self>) -> Subscription {
        match view {
            SessionView::Terminal(terminal) => Self::subscribe_terminal(id, terminal, window, cx),
            SessionView::Desktop(desktop) => {
                let entry = self.sessions.get(id);
                let host = match entry.map(|s| s.item()) {
                    Some(ItemKey::Host { host, .. }) => host.clone(),
                    _ => Default::default(),
                };
                let protocol = entry.and_then(desktop_protocol).unwrap_or(Protocol::Rdp);
                Self::subscribe_desktop(id, desktop, host, protocol, window, cx)
            }
        }
    }

    /// New window (Ctrl+Shift+N, Cmd+N, the ☰ menu): a window at this one's size, a little
    /// below and to the right of it, showing the sidebar and no Session.
    pub(super) fn new_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.next_window_bounds(window, None, cx);
        self.open_window(WindowBounds::Windowed(bounds), None, cx);
    }

    /// Where a window opened from `window` goes: at its size, with its top left at `origin`
    /// or else a little below and to the right of `window`'s, kept on its display.
    fn next_window_bounds(&self, window: &Window, origin: Option<Point<Pixels>>, cx: &App) -> Bounds<Pixels> {
        // Let go on another display: kept on that one, not pulled back onto this window's.
        let under = origin.and_then(|origin| {
            cx.displays().into_iter().map(|display| display.bounds()).find(|bounds| bounds.contains(&origin))
        });
        next_to(window.bounds(), origin, under.or_else(|| window.display(cx).map(|display| display.bounds())))
    }

    /// Open a Komando window at `bounds`, showing Session `show` if given (nothing otherwise).
    /// It opens after the update now under way: a window draws as it opens, and drawing it
    /// reads the Workspace. Restore tabs on start reopens windows with this.
    pub(crate) fn open_window(&mut self, bounds: WindowBounds, show: Option<usize>, cx: &mut Context<Self>) {
        self.open_window_then(bounds, show, |_, _, _| {}, cx);
    }

    /// `open_window`, then `then` in the new window once it is open.
    fn open_window_then(
        &mut self,
        bounds: WindowBounds,
        show: Option<usize>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let show_id = show;
        let show = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(id) = show {
                this.activate(id, window, cx);
            }
        };
        self.open_window_with(bounds, show, then, show_id, cx);
    }

    /// Open a Komando window at `bounds`: `show` sets up what it shows before it is first
    /// drawn, and `then` runs once it is open and in front. Should it fail to open, Session
    /// `moving` (one on its way there from another window) is shown where it came from again,
    /// rather than left in no window.
    pub(super) fn open_window_with(
        &mut self,
        bounds: WindowBounds,
        show: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        moving: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.entity();
        let options = window_options(bounds);
        cx.defer(move |cx| {
            let opened = cx.open_window(options, |window, cx| {
                ws.update(cx, |this, cx| {
                    this.register_window(window, cx);
                    this.enter(window, cx);
                    show(this, window, cx);
                });
                cx.new(|cx| gpui_component::Root::new(ws.clone(), window, cx))
            });
            match opened {
                Ok(handle) => {
                    let _ = handle.update(cx, |_, window, cx| {
                        window.activate_window();
                        ws.update(cx, |this, cx| {
                            this.enter(window, cx);
                            then(this, window, cx);
                        });
                    });
                }
                Err(err) => {
                    log::error!("open a window: {err:#}");
                    ws.update(cx, |this, cx| {
                        this.show_toast(format!("Couldn't open a new window: {err:#}"), cx);
                        if let Some(id) = moving {
                            let back = this.last_active.unwrap_or(this.w.id);
                            this.defer_in_window(back, cx, move |this, window, cx| this.activate(id, window, cx));
                        }
                    });
                }
            }
        });
    }

    /// Move to new window (a tab's menu, a desktop's toolbar), or a tab or sidebar row let go
    /// outside any Komando window: Session `id` goes to a new window at this one's size,
    /// with its top left at `origin` (beside this window's when `None`). This window shows
    /// what it would show had the Session closed: the other half of a split, or the tab next
    /// to it.
    pub(super) fn move_to_new_window(&mut self, id: usize, origin: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sessions.contains(id) {
            return;
        }
        let bounds = self.next_window_bounds(window, origin, cx);
        self.leave_window(id, window, cx);
        self.open_window(WindowBounds::Windowed(bounds), Some(id), cx);
    }

    /// "Open in new window" on a sidebar row without Sessions: a new window, opening the item
    /// there as a click on its row would.
    pub(super) fn open_item_in_new_window(&mut self, item: SidebarItem, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.next_window_bounds(window, None, cx);
        let open = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| this.activate_item(item, false, window, cx);
        self.open_window_then(WindowBounds::Windowed(bounds), None, open, cx);
    }

    /// Session `id` dragged over another Komando window and let go: it is shown there.
    pub(super) fn move_to_window(&mut self, id: usize, to: WindowId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sessions.contains(id) || to == self.w.id {
            return;
        }
        let next = self.sessions.move_to_window(id, to);
        self.show_instead(next, window, cx);
        // Drawn there from its next frame; the keyboard and its events go with it.
        self.defer_in_window(to, cx, move |this, window, cx| {
            this.activate(id, window, cx);
            window.activate_window();
        });
    }

    /// Session `id` leaves this window for another: this window shows what comes next.
    fn leave_window(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.sessions.leave_window(id);
        self.show_instead(next, window, cx);
    }

    /// A Session left this window: it shows `next` in its place, or what is left of its split.
    fn show_instead(&mut self, next: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        match next {
            Some(next) => self.activate(next, window, cx),
            None => {
                self.sync_split_views(cx);
                self.focus_active(window, cx);
            }
        }
        cx.notify();
    }

    /// "Show here" on the placeholder of a Session another window draws: this one draws it,
    /// and the other shows the placeholder.
    pub(super) fn show_here(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(id, window, cx);
    }

    /// "Go to window" on the placeholder: the window that draws the Session comes forward.
    pub(super) fn go_to_window(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(handle) = self.sessions.shown_elsewhere(id).and_then(|window| self.handle_of(window)) else { return };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
    }

    /// The pointer moved while a tab or a sidebar row is dragged: held outside the window,
    /// its Session is ready to move to another window.
    pub(super) fn drag_outside(&mut self, session: Option<usize>, position: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let size = window.viewport_size();
        let margin = px(TEAR_OFF_MARGIN);
        let outside = position.x < -margin
            || position.y < -margin
            || position.x > size.width + margin
            || position.y > size.height + margin;
        let tear_off = session
            .filter(|&id| outside && self.sessions.contains(id))
            .map(|session| TearOff { session, screen: window.bounds().origin + position });
        if self.w.tear_off != tear_off {
            if tear_off.is_some() {
                self.w.drop_target = None;
            }
            self.w.tear_off = tear_off;
            cx.notify();
        }
    }

    /// The mouse went up: a tab or row let go outside the window moves its Session to the
    /// Komando window under the pointer, or else to a new window with its title bar there.
    pub(super) fn finish_tear_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for state in self.states_mut() {
            state.native_drag = None;
        }
        let Some(tear_off) = self.w.tear_off.take() else { return };
        let here = self.w.id;
        // The window under the pointer; of several, the one most recently brought to the front,
        // which is on top of the others where they overlap.
        let under: Vec<WindowId> =
            self.states().filter(|s| s.id != here && s.bounds.contains(&tear_off.screen)).map(|s| s.id).collect();
        let on_top = under.iter().copied().max_by_key(|id| self.activation_order.iter().position(|w| w == id));
        match on_top {
            Some(to) => self.move_to_window(tear_off.session, to, window, cx),
            None => {
                // Its title bar under the pointer, as if the window had been carried out.
                let origin = tear_off.screen - point(px(140.), px(TITLE_BAR_HEIGHT / 2.));
                self.move_to_new_window(tear_off.session, Some(origin), window, cx);
            }
        }
    }

    /// Something every window's events go through first: a root-level listener for each kind
    /// of mouse event, in the capture phase, enters the window before any element's handler
    /// runs. Keys are entered by the app's keystroke interceptor (see `watch_keystrokes`).
    pub(super) fn render_window_entry(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = cx.entity().downgrade();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                fn enter_on<E: gpui::MouseEvent>(ws: &WeakEntity<Workspace>, window: &mut Window) {
                    let ws = ws.clone();
                    window.on_mouse_event(move |_: &E, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = ws.update(cx, |this, cx| this.enter(window, cx));
                        }
                    });
                }
                enter_on::<MouseDownEvent>(&ws, window);
                enter_on::<MouseUpEvent>(&ws, window);
                enter_on::<MouseMoveEvent>(&ws, window);
                enter_on::<ScrollEvent>(&ws, window);
                enter_on::<gpui::MousePressureEvent>(&ws, window);
                enter_on::<FileDropEvent>(&ws, window);
            },
        )
        .absolute()
        .size_0()
    }

    /// Komando quits: Restore tabs on start keeps every window open now, where it is.
    pub(super) fn watch_quit(cx: &mut Context<Self>) -> Subscription {
        cx.on_app_quit(|this, cx| {
            this.clear_copied_secret(cx);
            this.write_tabs();
            this.quitting = true;
            async {}
        })
    }

    /// Keystrokes reach actions before any element's key listener: enter the window a
    /// keystroke comes from before they run.
    pub(super) fn watch_keystrokes(cx: &mut Context<Self>) -> Subscription {
        let ws = cx.entity().downgrade();
        cx.intercept_keystrokes(move |_, window, cx| {
            let _ = ws.update(cx, |this, cx| this.enter(window, cx));
        })
    }

    /// Keep each window's state when one closes, and let another take over what was bound to
    /// it.
    pub(super) fn watch_window_closes(cx: &mut Context<Self>) -> Subscription {
        let ws = cx.entity().downgrade();
        cx.on_window_closed(move |cx, closed| {
            let Some(ws) = ws.upgrade() else { return };
            let next = ws.update(cx, |this, cx| {
                let next = this.window_closed(closed);
                // The last one: the Workspace goes with it, before the app says it quits.
                if next.is_none() {
                    this.clear_copied_secret(cx);
                }
                // Without it, while others stay open. The last one stays in the list (it is
                // kept when it closes, see `window_closed`), as Komando quits with it. Windows
                // closed by quitting (Cmd+Q closes them one by one) stay in it too.
                if !this.quitting {
                    this.write_tabs();
                }
                next
            });
            let Some(next) = next else { return };
            let _ = next.update(cx, |_, window, cx| {
                ws.update(cx, |this, cx| {
                    this.enter(window, cx);
                    this.adopt_window(closed, window, cx);
                })
            });
        })
    }

    /// The placeholder in place of a Session another window draws: what it is, and the two
    /// ways to it. Laid out like an empty pane, so nothing moves when it is drawn here again.
    pub(super) fn render_shown_elsewhere(&self, id: usize, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let label = self.sessions.get(id).map(|s| self.sessions.display_name(s)).unwrap_or_default();
        island(p)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(24.))
            .child(icon_el("app-window", 28., p.text_faint))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("Shown in another window"))
            .child(
                div()
                    .max_w(px(360.))
                    .text_center()
                    .text_size(px(13.))
                    .text_color(p.text_muted)
                    .child(format!("{label} is open in another Komando window.")),
            )
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .gap(px(8.))
                    .child(button(("shown-elsewhere-go", id), "Go to window", ButtonKind::Ghost, p).on_click(cx.listener_in(
                        move |this, _: &ClickEvent, _, cx| this.go_to_window(id, cx),
                    )))
                    .child(button(("shown-elsewhere-here", id), "Show here", ButtonKind::Primary, p).on_click(cx.listener_in(
                        move |this, _: &ClickEvent, window, cx| this.show_here(id, window, cx),
                    ))),
            )
            .into_any_element()
    }
}

/// How every Komando window opens: Komando draws its own title bar (see
/// `Workspace::render_title_bar`), and every window is called Komando.
pub(crate) fn window_options(bounds: WindowBounds) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(MIN_WINDOW_SIZE),
        titlebar: Some(gpui::TitlebarOptions {
            // Like Windows' own consoles, so the taskbar tells the windows apart.
            title: Some(if crate::elevate::is_elevated() { "Administrator: Komando" } else { "Komando" }.into()),
            appears_transparent: true,
            traffic_light_position: TRAFFIC_LIGHT_POSITION,
        }),
        app_id: Some("komando".into()),
        ..Default::default()
    }
}

/// The size the first window opens at when there is no place to restore it to.
const DEFAULT_WINDOW_SIZE: gpui::Size<Pixels> = gpui::Size { width: px(1280.), height: px(800.) };

/// How much of a window's title bar must lie on a display for it to be reopened where it was:
/// enough to grab it and drag it.
const ON_DISPLAY_WIDTH: f32 = 100.;
const ON_DISPLAY_HEIGHT: f32 = TITLE_BAR_HEIGHT / 2.;

/// Where the first window opens: where the first window Restore tabs on start kept was
/// (`saved`), when that is still on a display, or else centered on the main display.
pub(crate) fn first_window_bounds(saved: Option<&SavedWindow>, cx: &App) -> WindowBounds {
    saved
        .and_then(|saved| restored_bounds(saved, &display_bounds(cx)))
        .unwrap_or_else(|| WindowBounds::Windowed(Bounds::centered(None, DEFAULT_WINDOW_SIZE, cx)))
}

/// Every connected display's place on the desktop.
pub(super) fn display_bounds(cx: &App) -> Vec<Bounds<Pixels>> {
    cx.displays().iter().map(|display| display.bounds()).collect()
}

/// A window Restore tabs on start kept, as gpui opens it: at least the smallest a Komando
/// window can be. `None` when it would be out of reach, on no display of `displays` (one
/// disconnected since, or a smaller one now).
pub(super) fn restored_bounds(saved: &SavedWindow, displays: &[Bounds<Pixels>]) -> Option<WindowBounds> {
    if ![saved.x, saved.y, saved.width, saved.height].iter().all(|v| v.is_finite()) {
        return None;
    }
    let size = gpui::Size {
        width: px(saved.width).max(MIN_WINDOW_SIZE.width),
        height: px(saved.height).max(MIN_WINDOW_SIZE.height),
    };
    let bounds = Bounds { origin: point(px(saved.x), px(saved.y)), size };
    if !on_a_display(bounds, displays) {
        return None;
    }
    Some(match saved.state {
        SavedWindowState::Windowed => WindowBounds::Windowed(bounds),
        SavedWindowState::Maximized => WindowBounds::Maximized(bounds),
        SavedWindowState::FullScreen => WindowBounds::Fullscreen(bounds),
    })
}

/// Restore tabs on start keeps a window's place in `saved`.
pub(super) fn save_bounds(bounds: WindowBounds, saved: &mut SavedWindow) {
    let (state, place) = match bounds {
        WindowBounds::Windowed(place) => (SavedWindowState::Windowed, place),
        WindowBounds::Maximized(place) => (SavedWindowState::Maximized, place),
        WindowBounds::Fullscreen(place) => (SavedWindowState::FullScreen, place),
    };
    saved.state = state;
    saved.x = f32::from(place.origin.x);
    saved.y = f32::from(place.origin.y);
    saved.width = f32::from(place.size.width);
    saved.height = f32::from(place.size.height);
}

/// Whether a window at `bounds` can be reached: enough of its title bar lies on one of
/// `displays` to grab it.
fn on_a_display(bounds: Bounds<Pixels>, displays: &[Bounds<Pixels>]) -> bool {
    let title_bar =
        Bounds { origin: bounds.origin, size: gpui::Size { width: bounds.size.width, height: px(TITLE_BAR_HEIGHT) } };
    displays.iter().any(|display| {
        let left = title_bar.left().max(display.left());
        let right = title_bar.right().min(display.right());
        let top = title_bar.top().max(display.top());
        let bottom = title_bar.bottom().min(display.bottom());
        right - left >= px(ON_DISPLAY_WIDTH) && bottom - top >= px(ON_DISPLAY_HEIGHT)
    })
}

/// A window opened from one at `from`: at its size, with its top left at `origin` or else a
/// little below and to the right of `from`'s, kept on `display`.
pub(super) fn next_to(
    from: Bounds<Pixels>,
    origin: Option<Point<Pixels>>,
    display: Option<Bounds<Pixels>>,
) -> Bounds<Pixels> {
    let offset = point(px(NEW_WINDOW_OFFSET), px(NEW_WINDOW_OFFSET));
    let mut bounds = Bounds { origin: origin.unwrap_or(from.origin + offset), size: from.size };
    if let Some(display) = display {
        bounds.size.width = bounds.size.width.min(display.size.width);
        bounds.size.height = bounds.size.height.min(display.size.height);
        let max = display.bottom_right() - point(bounds.size.width, bounds.size.height);
        bounds.origin.x = bounds.origin.x.min(max.x).max(display.origin.x);
        bounds.origin.y = bounds.origin.y.min(max.y).max(display.origin.y);
    }
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: gpui::Size { width: px(width), height: px(height) } }
    }

    fn saved(x: f32, y: f32, width: f32, height: f32, state: SavedWindowState) -> SavedWindow {
        SavedWindow { x, y, width, height, state, ..SavedWindow::default() }
    }

    /// A 1920×1080 display, and a 1280×1024 one to its left.
    fn displays() -> Vec<Bounds<Pixels>> {
        vec![rect(0., 0., 1920., 1080.), rect(-1280., 0., 1280., 1024.)]
    }

    #[test]
    fn a_window_reopens_where_it_was_on_any_display() {
        let windowed = saved(100., 50., 1000., 700., SavedWindowState::Windowed);
        assert_eq!(restored_bounds(&windowed, &displays()), Some(WindowBounds::Windowed(rect(100., 50., 1000., 700.))));
        let maximized = saved(-1200., 10., 900., 600., SavedWindowState::Maximized);
        assert_eq!(restored_bounds(&maximized, &displays()), Some(WindowBounds::Maximized(rect(-1200., 10., 900., 600.))));
        let full_screen = saved(0., 0., 1920., 1080., SavedWindowState::FullScreen);
        assert_eq!(restored_bounds(&full_screen, &displays()), Some(WindowBounds::Fullscreen(rect(0., 0., 1920., 1080.))));
    }

    #[test]
    fn a_window_whose_title_bar_is_on_no_display_is_not_put_back_there() {
        // On a display to the right, unplugged since.
        assert_eq!(restored_bounds(&saved(2000., 100., 800., 600., SavedWindowState::Windowed), &displays()), None);
        // Below the smaller display's bottom, beside the larger one.
        assert_eq!(restored_bounds(&saved(-900., 1030., 800., 600., SavedWindowState::Maximized), &displays()), None);
        // Only a sliver of its title bar left on screen.
        assert_eq!(restored_bounds(&saved(1850., 100., 800., 600., SavedWindowState::Windowed), &displays()), None);
        assert_eq!(restored_bounds(&saved(100., -30., 800., 600., SavedWindowState::Windowed), &displays()), None);
        // Most of it off screen, but its title bar can still be grabbed.
        assert!(restored_bounds(&saved(1700., 900., 800., 600., SavedWindowState::Windowed), &displays()).is_some());
        assert_eq!(restored_bounds(&saved(f32::NAN, 0., 800., 600., SavedWindowState::Windowed), &displays()), None);
        assert_eq!(restored_bounds(&saved(0., 0., 800., 600., SavedWindowState::Windowed), &[]), None, "no display");
    }

    #[test]
    fn a_restored_window_is_at_least_the_smallest_size() {
        let tiny = saved(10., 10., 100., 0., SavedWindowState::Windowed);
        assert_eq!(
            restored_bounds(&tiny, &displays()),
            Some(WindowBounds::Windowed(Bounds { origin: point(px(10.), px(10.)), size: MIN_WINDOW_SIZE }))
        );
    }

    #[test]
    fn a_windows_place_is_kept_as_it_reopens() {
        for bounds in [
            WindowBounds::Windowed(rect(-1200.5, 30., 1000., 700.)),
            WindowBounds::Maximized(rect(0., 0., 1280., 800.)),
            WindowBounds::Fullscreen(rect(10., 20., 900., 640.)),
        ] {
            let mut kept = SavedWindow::default();
            save_bounds(bounds, &mut kept);
            assert_eq!(restored_bounds(&kept, &displays()), Some(bounds));
        }
    }

    #[test]
    fn a_new_window_opens_below_and_right_of_the_last_kept_on_its_display() {
        let display = rect(0., 0., 1920., 1080.);
        assert_eq!(next_to(rect(100., 100., 800., 600.), None, Some(display)), rect(132., 132., 800., 600.));
        assert_eq!(next_to(rect(1100., 450., 800., 600.), None, Some(display)), rect(1120., 480., 800., 600.), "kept on it");
        assert_eq!(next_to(rect(0., 0., 800., 600.), Some(point(px(500.), px(20.))), None), rect(500., 20., 800., 600.));
    }
}
