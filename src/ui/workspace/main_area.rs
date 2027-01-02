//! The window's main area: the title bar with the shown item's tabs, the panes, and the
//! empty and welcome screens.

use super::sessions::{Side, Split};
use super::tab_strip::{StripAt, TabPlace};
use super::*;

/// While the window has its frame, the frame's top line covers the bar's first pixel, so the
/// bar's buttons and tabs move down half a pixel to sit evenly between it and the pane's
/// border. Maximized, the bar starts at the screen's edge and they sit dead centre.
const TITLE_BAR_NUDGE: f32 = 1.;
/// The row of tabs over each pane of a split: a tab (28) and room around it.
pub(super) const PANE_TABS_HEIGHT: f32 = 36.;
/// A terminal area at least this wide has room in the title bar for both rows of tabs of a split,
/// each over its pane; a narrower one gives each pane a row of its own (ADR 0030).
const TITLE_ROWS_MIN: f32 = 1100.;
/// A pane narrower than this keeps its tabs to their icons. Wider, they keep their labels while
/// they fit (see `render_tab_row`).
const PANE_NARROW: f32 = 300.;

impl Workspace {
    /// The kinds of Session an item offers, which have tabs even before they are opened: a
    /// Host's (see `Host::sessions`), a Local Shell's terminal.
    pub(super) fn item_offers(&self, item: &ItemKey) -> Vec<Protocol> {
        match item {
            ItemKey::Host { host, .. } => self.library.host(host).map(|h| h.sessions()).unwrap_or_default(),
            ItemKey::Shell { .. } | ItemKey::Serial { .. } => vec![Protocol::Ssh],
        }
    }

    /// The shown item's tabs, in order (see `Sessions::tabs_of`).
    pub(super) fn item_tabs(&self, item: &ItemKey) -> Vec<sessions::Tab> {
        self.sessions.tabs_of(item, &self.item_offers(item))
    }

    /// The Session a row of tabs is for: the one shown, or in a split the pane's.
    pub(super) fn strip_session(&self, at: StripAt) -> Option<usize> {
        match (at, self.sessions.shown_split()) {
            (StripAt::Title, None) => self.sessions.active(),
            (StripAt::Title, Some(_)) => None,
            (StripAt::Pane(Side::Left), Some(split)) => Some(split.left),
            (StripAt::Pane(Side::Right), Some(split)) => Some(split.right),
            (StripAt::Pane(_), None) => None,
        }
    }

    /// The width of the terminal area, where the Sessions are shown.
    pub(super) fn terminal_area_width(&self, window: &Window) -> f32 {
        let window_width = f32::from(window.bounds().size.width);
        window_width - ISLAND_GAP * 2. - if self.w.sidebar_visible { self.sidebar_width(window) + ISLAND_GAP } else { 0. }
    }

    /// Whether a shown split's rows of tabs sit in the title bar, each over its pane, rather than
    /// in a row of their own over each pane. It goes by the window's width alone, never the
    /// divider's place: dragging the divider never moves the rows down or up, which would make
    /// both terminals jump in height.
    pub(super) fn split_rows_in_title(&self, window: &Window) -> bool {
        self.sessions.shown_split().is_some() && self.terminal_area_width(window) >= TITLE_ROWS_MIN
    }

    /// A pane's row: whose tabs they are (the item's icon and name, as its sidebar row has them),
    /// then its tabs, state and actions. `width` is the pane's. In the title bar over the pane, or
    /// in a row of its own above it.
    fn render_pane_row(&self, id: usize, side: Side, width: f32, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.sessions.active() == Some(id);
        // Narrow, tabs keep to their icons.
        let strip = self.render_session_strip(id, StripAt::Pane(side), width < PANE_NARROW, p, cx);
        let owner = self.sessions.get(id).and_then(|entry| self.item_for_key(entry.item())).map(|item| {
            let color = match &item {
                SidebarItem::Host { project, .. } => project_color(&project.color),
                _ => p.brand,
            };
            let icon = item.icon();
            div()
                .flex_shrink_0()
                .max_w(px(180.))
                .min_w_0()
                .pl(px(8.))
                .pr(px(4.))
                .flex()
                .items_center()
                .gap(px(7.))
                .child(icon_el(&icon, 14., item.icon_color(&icon, color, p)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(item.label().to_string()),
                )
        });
        div()
            .id(("pane-tabs", id))
            .flex_1()
            .min_w_0()
            .h_full()
            // As far in from the island's right edge as the name is from its left, so the two
            // rows sit evenly either side of the divider.
            .pr(px(8.))
            .flex()
            .items_center()
            // The other pane's row is quieter: the focused pane's is the one Ctrl+Tab and the
            // shortcuts act on. Opacity alone, so nothing moves as the focus goes from one to the
            // other.
            .when(!focused, |el| el.opacity(0.75))
            .children(owner)
            .children(strip)
            .into_any_element()
    }

    /// The title bar's part over the terminal area in a split wide enough for it: each pane's row
    /// over that pane, following the divider, the right one ending at Close split view. `end` is
    /// the room before the window buttons.
    fn render_split_title_rows(&self, split: Split, end: gpui::Div, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // Where this part of the title bar starts in the window, as last drawn; before that, where
        // it is beside the sidebar.
        let fallback = if self.w.sidebar_visible { self.sidebar_width(window) + ISLAND_GAP * 2. } else { ISLAND_GAP };
        let start = self.w.tab_strip.title_x.get().unwrap_or(fallback);
        let area_x = ISLAND_GAP + if self.w.sidebar_visible { self.sidebar_width(window) + ISLAND_GAP } else { 0. };
        let panes = self.terminal_area_width(window) - ISLAND_GAP;
        let left_width = panes * self.sessions.split_ratio();
        let right_width = panes - left_width;
        // The left pane's row starts no further left than this part (the menu buttons are there
        // while the sidebar is hidden).
        let left_x = area_x - start;
        let right_x = left_x + left_width + ISLAND_GAP;
        let measure = {
            let x = self.w.tab_strip.title_x.clone();
            let view = cx.entity_id();
            move |bounds: gpui::Bounds<gpui::Pixels>, window: &mut Window, _: &mut gpui::App| {
                let now = f32::from(bounds.origin.x);
                if x.get().is_none_or(|was| (was - now).abs() > 0.5) {
                    x.set(Some(now));
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
            }
        };
        div()
            .id("session-strip")
            .relative()
            .min_w_0()
            .flex_1()
            .h_full()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(left_x.max(0.)))
                    .w(px(left_width + left_x.min(0.)))
                    .flex()
                    .child(self.render_pane_row(split.left, Side::Left, left_width, p, cx)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(right_x))
                    .right_0()
                    .flex()
                    .items_center()
                    .child(self.render_pane_row(split.right, Side::Right, right_width, p, cx))
                    .child(
                        strip_action("close-split", "columns-2", "Close split view", false, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.close_split(window, cx))),
                    )
                    .child(end),
            )
            .child(gpui::canvas(measure, |_, _, _, _| {}).absolute().size_full())
            .into_any_element()
    }

    /// What is done in a pane's row of tabs is done in that pane: it takes the keyboard first.
    /// (The row's controls keep the press from the pane itself, as they do in the title bar.)
    pub(super) fn focus_strip(&mut self, at: StripAt, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.strip_session(at).filter(|&id| self.sessions.active() != Some(id)) {
            self.activate(id, window, cx);
        }
    }

    /// The title bar over the Sessions: the shown Session's row of tabs and its state and
    /// actions. In a split each pane has its own (ADR 0030), and the bar keeps only Close split
    /// view, where the state ends otherwise.
    fn render_title_strip(&self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Room between the Session's actions and the window buttons.
        let end = || div().flex_shrink_0().w(px(12.)).h(px(16.)).ml(px(7.)).mr(px(6.)).border_r_1().border_color(p.border);
        if let Some(split) = self.sessions.shown_split().filter(|_| self.split_rows_in_title(window)) {
            return Some(self.render_split_title_rows(split, end(), p, window, cx));
        }
        if self.sessions.shown_split().is_some() {
            return Some(
                div()
                    .id("session-strip")
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        strip_action("close-split", "columns-2", "Close split view", false, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.close_split(window, cx))),
                    )
                    .child(end())
                    .into_any_element(),
            );
        }
        let id = self.sessions.active()?;
        // A narrow window keeps each tab to its icon (and number), as do tabs whose labels
        // don't all fit (see `render_tab_row`).
        let narrow = f32::from(window.bounds().size.width) - if self.w.sidebar_visible { self.sidebar_width(window) } else { 0. } < 760.;
        let strip = self.render_session_strip(id, StripAt::Title, narrow, p, cx)?;
        // A Local Shell's row ends with its tabs: there is nothing for the line to set apart from
        // the window buttons, only the room to keep.
        let local = self.sessions.get(id).is_some_and(|entry| matches!(entry.kind(), SessionKind::Local { .. }));
        let end = end().when(local, |el| el.border_0());
        Some(div().id("session-strip").min_w_0().flex_1().h_full().flex().items_center().child(strip).child(end).into_any_element())
    }

    /// A Session's row: its item's tabs, one for each kind of Session it offers and one for each
    /// other Session it has open (ADR 0020), then the Session's state and actions. In the title
    /// bar, or over its pane in a split.
    fn render_session_strip(&self, id: usize, at: StripAt, narrow: bool, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let entry = self.sessions.get(id)?;
        let item = entry.item().clone();
        let tabs = self.item_tabs(&item);
        // A Serial Port has one Session: nothing to add.
        let add = (!matches!(item, ItemKey::Serial { .. })).then(|| self.render_new_tab_button(&item, at, p, cx));
        let target = match entry.kind() {
            SessionKind::Ssh { host_id } | SessionKind::Files { host_id } => entry
                .project_id()
                .and_then(|id| self.library.resolve(id, host_id))
                .map(|r| {
                    let user = r.user.clone().map(|u| format!("{u}@")).unwrap_or_default();
                    format!("{user}{}:{}", r.address, r.port)
                })
                .unwrap_or_default(),
            SessionKind::Telnet { host_id } => self
                .library
                .host(host_id)
                .map(|h| format!("{}:{}", h.address, h.telnet_port))
                .unwrap_or_default(),
            SessionKind::Ftp { host_id } => self.ftp_target(host_id),
            SessionKind::Local { .. } => String::new(),
            SessionKind::Serial { port, cable, saved } => {
                format!("{} · {}", crate::serial::short_name(port), self.serial_config(saved.as_deref(), cable).summary())
            }
            SessionKind::Desktop { host_id, protocol } => {
                entry.project_id().map(|p| self.desktop_target(p, host_id, *protocol)).unwrap_or_default()
            }
        };
        let desktop_buttons = self.desktop_strip_buttons(entry, p, cx);
        let forwards_button = self.forwards_strip_button(entry, p, cx);
        let status_text = match entry.status() {
            Status::Connecting => "Connecting",
            Status::Connected => "Connected",
            Status::Disconnected(_) => "Disconnected",
        };
        let live = entry.is_live();
        let failed = entry.failed();
        let ssh = matches!(
            entry.kind(),
            SessionKind::Ssh { .. } | SessionKind::Files { .. } | SessionKind::Telnet { .. } | SessionKind::Ftp { .. } | SessionKind::Serial { .. }
        );
        // The same signal bars for every connection, and a dot for a Serial Port. A Local Shell
        // has no connection to show the state of: its tab marks it starting or failed, and the
        // sidebar has its dot.
        let indicator = match entry.kind() {
            SessionKind::Local { .. } => None,
            SessionKind::Ssh { .. } | SessionKind::Files { .. } => {
                let hops = entry.ui.view.terminal().map(|view| view.read(cx).latency.as_slice()).unwrap_or_default();
                Some(connection_indicator(entry.status(), Some(hops), "SSH", &target, &self.w.searching_bars, cx.reduce_motion(), p).into_any_element())
            }
            SessionKind::Desktop { protocol, .. } => {
                Some(connection_indicator(entry.status(), None, protocol.label(), &target, &self.w.searching_bars, cx.reduce_motion(), p).into_any_element())
            }
            SessionKind::Telnet { .. } => {
                Some(connection_indicator(entry.status(), None, "Telnet", &target, &self.w.searching_bars, cx.reduce_motion(), p).into_any_element())
            }
            SessionKind::Ftp { host_id } => {
                let label = if self.library.host(host_id).is_none_or(|h| h.ftp_server.tls) { "FTPS" } else { "FTP" };
                Some(connection_indicator(entry.status(), None, label, &target, &self.w.searching_bars, cx.reduce_motion(), p).into_any_element())
            }
            SessionKind::Serial { .. } => Some(
                status_dot(match entry.status() {
                    Status::Connecting => p.warning,
                    Status::Connected => p.success,
                    Status::Disconnected(_) => p.text_faint,
                })
                .into_any_element(),
            ),
        };
        // The state's tooltip says it in words, and where it is connected: the tabs say which
        // Session it is. The signal bars have their own; a Serial Port's dot needs this one.
        let serial = matches!(entry.kind(), SessionKind::Serial { .. });
        // A Serial Session's speed and framing, which a click changes.
        let serial_settings = match entry.kind() {
            SessionKind::Serial { port, cable, saved } => {
                let summary = self.serial_config(saved.as_deref(), cable).summary();
                let key = entry.item().clone();
                let tip: SharedString = format!("{} settings", crate::serial::short_name(port)).into();
                Some(
                    div()
                        .id("serial-settings")
                        .role(gpui::Role::Button)
                        .aria_label(format!("{summary}, port settings"))
                        .tab_index(0)
                        .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                        .flex_shrink_0()
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(p.corner(6.))
                        .cursor_pointer()
                        .font_family(p.mono_family)
                        .text_size(px(11.5))
                        .text_color(p.text_muted)
                        .hover(|s| s.bg(p.hover).text_color(p.text))
                        // Its hitbox hides the title bar's drag area: see `strip_action`.
                        .occlude()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                            let item = this.serial_item(&key);
                            this.open_serial_settings(item, super::serial_ports::SerialFocus::None, window, cx)
                        }))
                        .child(summary),
                )
            }
            _ => None,
        };
        let tip: SharedString = if target.is_empty() { status_text.into() } else { format!("{status_text} · {target}").into() };
        Some(
            div()
                .id("session-row")
                .min_w_0()
                .flex_1()
                .h_full()
                .pl(px(4.))
                .flex()
                .items_center()
                .gap(px(7.))
                // Too many to fit: as many as fit, then "+N" for the rest, then +. The empty
                // middle after them stays draggable: only the controls catch the mouse.
                .child(self.render_tab_row(at, &item, &tabs, Some(id), narrow, add, p, cx))
                // Left of the state, so the forwards appearing as it connects don't move it:
                // everything from the state rightwards keeps its place while a Session connects
                // and disconnects.
                .children(forwards_button)
                .children(serial_settings)
                .children(indicator.map(|indicator| {
                    div()
                        .id("session-state")
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .when(serial, |el| {
                            el.aria_label(tip.clone()).tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        })
                        // The state is the icon's alone; its words are in the tooltip.
                        .child(indicator)
                }))
                .when(ssh, |el| {
                    // End the connection, keeping the terminal and its output to reconnect later.
                    // Its room stays when there is nothing to disconnect.
                    el.child(match live {
                        true => strip_action_untipped("session-disconnect", "unplug", "Disconnect", false, p)
                            .tooltip(|window, cx| Tooltip::new("Disconnect, keeping the output").build(window, cx))
                            .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.end_session(id, EndRequest::Disconnect, window, cx)))
                            .into_any_element(),
                        false => div().flex_shrink_0().size(px(26.)).into_any_element(),
                    })
                    // A new connection in the same Session, the earlier output kept above: for
                    // one that dropped or hangs. An icon in every state, lit while the Session
                    // is down, so the bar keeps its layout.
                    .child(
                        strip_action_untipped("session-reconnect", "refresh-cw", "Reconnect", false, p)
                            .tooltip(move |window, cx| Tooltip::new(if failed { "Try again" } else { "Reconnect" }).build(window, cx))
                            .when(!live, |el| el.bg(p.hover))
                            .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.reconnect(id, window, cx))),
                    )
                })
                // In the same place as a terminal's disconnect and reconnect.
                .children(desktop_buttons)
                .into_any_element(),
        )
    }

    /// One of the shown item's tabs. A main tab stays while its Session is closed, dimmed: a
    /// click opens it. × closes another Session, and disconnects a live main one, keeping its
    /// output; a live main Files or FTP one it closes, as there is no output to keep. Ctrl+click opens another of its kind; a right-click has the Session's menu.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_tab(
        &self, at: StripAt, item: &ItemKey, tab: sessions::Tab, compact: bool, place: TabPlace, p: AppPalette, cx: &mut Context<Self>,
    ) -> AnyElement {
        let session = tab.session().and_then(|id| self.sessions.get(id));
        let id = session.map(|s| s.id());
        let protocol = tab.protocol();
        let main = matches!(tab, sessions::Tab::Main { .. });
        let active = id.is_some() && id == self.sessions.active();
        let beside = !active && id.is_some_and(|id| self.sessions.shown_split().is_some_and(|split| split.contains(id)));
        let live = session.is_some_and(|s| s.is_live());
        // Drawn in another window: this one shows a placeholder for it.
        let elsewhere = id.is_some_and(|id| self.sessions.shown_elsewhere(id).is_some());
        let label = self.sessions.tab_label(item, tab);
        let sidebar_item = self.item_for_key(item);
        let icon: String = match (&sidebar_item, item) {
            (Some(own @ (SidebarItem::Shell { .. } | SidebarItem::Serial(_))), _) => own.icon(),
            _ => protocol.icon().to_string(),
        };
        let color = match &sidebar_item {
            Some(SidebarItem::Host { project, .. }) => project_color(&project.color),
            _ => p.brand,
        };
        // Only a state that needs a look gets a mark, a dot on the icon's corner: it never
        // changes the tab's width, so the tabs beside it stay put.
        let mark: Option<Hsla> = session.and_then(|s| self.tab_mark(s, p)).map(|(color, _)| color);
        let panel_focus = match place {
            TabPlace::Panel(n) => self.w.tab_strip.panel_tab_focus(n),
            TabPlace::Strip { .. } => None,
        };
        let in_panel = matches!(place, TabPlace::Panel(_));
        // Behind the mark's ring: what the tab sits on.
        let backdrop = if in_panel { p.surface } else { p.canvas };
        // Not opened yet: there, but fainter than one that is closed or dropped, as faint as
        // still reads.
        let text_color = if active {
            p.active_text
        } else if live {
            p.text_muted
        } else if session.is_some() {
            p.text_faint
        } else {
            crate::theme::faded(p.text_faint, backdrop, 4.5)
        };
        let icon_color = match &sidebar_item {
            Some(shell @ SidebarItem::Shell { .. }) => shell.icon_color(&icon, color, p),
            // The project's color where it shows on the selection's fill, else as near as does.
            _ if active => crate::theme::legible(color, p.active, 3.),
            _ => text_color,
        };
        // What sits on the selected tab's fill is drawn in the selection's colors.
        let tp = if active { p.highlighted() } else { p };
        // × on another Session, and on a main one while it is connected. A main terminal's
        // only disconnects, keeping its output; Files and FTP have none to keep, so theirs closes.
        let files = session.is_some_and(|s| matches!(s.kind(), SessionKind::Files { .. } | SessionKind::Ftp { .. }));
        let close = match (main, live) {
            (false, _) => Some((EndRequest::Close, "Close")),
            (true, true) if files => Some((EndRequest::Close, "Close")),
            (true, true) => Some((EndRequest::Disconnect, "Disconnect")),
            (true, false) => None,
        };
        let quick_close = self.settings.quick_close;
        let menu = id.map(|id| self.session_menu(id, cx));
        let dragged = sidebar_item.as_ref().zip(id).map(|(sidebar_item, id)| self.dragged(sidebar_item, Some(id), color));
        let click_item = item.clone();
        let tab_id = SharedString::from(format!("tab-{item:?}-{protocol:?}-{}", id.unwrap_or(0)));
        let tooltip: SharedString = match (session, elsewhere) {
            (_, true) => format!("{label}: shown in another window").into(),
            (None, _) => format!("Open {label}").into(),
            (Some(s), _) => match s.status() {
                Status::Disconnected(reason) if !reason.is_empty() && reason != crate::session::CLOSED_BY_USER => {
                    // Some reasons are whole sentences.
                    format!("{label}: {}. Click to reconnect.", reason.trim_end_matches('.')).into()
                }
                Status::Disconnected(_) => format!("{label}: disconnected. Click to reconnect.").into(),
                // What its shell says it is doing, when that says something.
                _ => match useful_title(s) {
                    Some(title) => format!("{label} · {title}").into(),
                    None => label.clone(),
                },
            },
        };
        let tab = div()
            .id(tab_id)
            .group(SharedString::from(format!("tab-group-{protocol:?}-{}", id.unwrap_or(0))))
            .role(gpui::Role::Tab)
            .aria_label(label.clone())
            .aria_selected(active)
            .when_some(panel_focus, |el, focus| el.track_focus(&focus))
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
            .relative()
            .flex_shrink_0()
            .h(px(28.))
            .pl(px(9.))
            // Not opened yet, it has no ×: even on both sides. Opening it is a click on it, so
            // its growing then moves nothing the pointer is on its way to.
            .pr(px(if session.is_some() { 4. } else { 10. }))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(p.corner(8.))
            .text_size(px(12.5))
            .font_weight(crate::theme::MEDIUM)
            .text_color(text_color)
            .cursor_pointer()
            .map(|el| {
                if active {
                    el.bg(p.active)
                } else {
                    el.when(beside, |el| el.bg(p.hover)).hover(|s| s.bg(p.hover).text_color(p.hover_text))
                }
            })
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            // Its hitbox hides the title bar's drag area: see `strip_action`.
            .occlude()
            .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                let another = event.modifiers().control && !protocol.is_desktop();
                // Choosing a tab in the panel closes it; closing one there keeps it open.
                if in_panel {
                    this.close_tab_panel(window, cx);
                }
                this.focus_strip(at, window, cx);
                this.click_tab(&click_item, protocol, id, another, window, cx);
            }))
            .when_some(close.filter(|_| quick_close.on_middle_click()).zip(id), |el, ((request, _), id)| {
                el.on_aux_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                    if event.is_middle_click() {
                        cx.stop_propagation();
                        this.end_session(id, request, window, cx);
                    }
                }))
            })
            .when_some(dragged, |el, dragged| el.on_drag(dragged, self.drag_preview(cx)))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(icon_el(&icon, 14., icon_color))
                    .when_some(mark, |el, color| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(-3.))
                                .right(px(-3.))
                                .size(px(7.))
                                .rounded_full()
                                .border_1()
                                .border_color(if active { p.active } else { backdrop })
                                .bg(if active { crate::theme::legible(color, p.active, 3.) } else { color }),
                        )
                    }),
            )
            // Narrow: the icon, and the number of another Session of its kind.
            .map(|el| match (compact, session.map(|s| s.number()).filter(|n| *n > 1)) {
                (false, _) => el.child(div().max_w(px(160.)).truncate().child(label.clone())),
                (true, Some(number)) => el.child(div().text_size(px(11.)).child(number.to_string())),
                (true, None) => el,
            })
            // The ×'s room is always there once it is opened, empty when there's nothing to
            // close, so a tab keeps its width as its Session connects and disconnects.
            .when(session.is_some(), |el| el.child(match close.zip(id) {
                Some(((request, tip), id)) => {
                    let tip: SharedString = tip.into();
                    // The sidebar row's ×, so the two look and act alike.
                    crate::ui::widgets::close_button(SharedString::from(format!("tab-close-{id}")), 20., tp)
                        .aria_label(tip.clone())
                        .flex_shrink_0()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.end_session(id, request, window, cx);
                        }))
                        .into_any_element()
                }
                None => div().flex_shrink_0().size(px(20.)).into_any_element(),
            }));
        // Out of view: laid out, to be measured, but neither drawn nor reached by Tab.
        let tab = tab.when(place == (TabPlace::Strip { hidden: true }), |mut el| {
            el.style().visibility = Some(gpui::Visibility::Hidden);
            el
        });
        match menu {
            Some(menu) => tab.context_menu(menu).into_any_element(),
            None => tab.into_any_element(),
        }
    }

    /// The mark on a tab whose Session needs a look, and how pressing that is: something new
    /// out of sight, connecting, failed.
    pub(super) fn tab_mark(&self, session: &SessionEntry, p: AppPalette) -> Option<(Hsla, u8)> {
        match session.status() {
            Status::Connected if self.sessions.busy_out_of_sight(session) => Some((p.success, 0)),
            Status::Connected => None,
            Status::Connecting => Some((p.warning, 1)),
            Status::Disconnected(_) if session.failed() => Some((p.danger, 2)),
            Status::Disconnected(_) => None,
        }
    }

    /// A click on a tab: show its Session (reconnecting one that dropped), or open it.
    /// `another`: one more of its kind.
    fn click_tab(&mut self, item: &ItemKey, protocol: Protocol, session: Option<usize>, another: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        match (item, session) {
            (_, Some(id)) if !another => self.show_session(id, window, cx),
            (ItemKey::Host { project, host }, _) => self.open_kind(&project.clone(), &host.clone(), protocol, another, window, cx),
            (ItemKey::Shell { .. } | ItemKey::Serial { .. }, _) => {
                if let Some(shell) = self.item_for_key(item) {
                    self.activate_item(shell, true, window, cx);
                }
            }
        }
    }

    /// The + after the tabs: a menu of the kinds of Session a Host offers (a Local Shell's opens
    /// another at once).
    fn render_new_tab_button(&self, item: &ItemKey, at: StripAt, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let menu_open = self.w.tab_menu.is_open();
        let item = item.clone();
        let tip = if matches!(item, ItemKey::Host { .. }) { "New session" } else { "New session (Ctrl+Shift+T)" };
        strip_action_untipped("tab-new", "plus", "New session", false, p)
            .size(px(26.))
            .when(!menu_open, |el| el.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx)))
            .aria_expanded(menu_open)
            .when(menu_open, |el| el.bg(p.open_fill()))
            .capture_any_mouse_down(cx.listener_in(|this, _: &gpui::MouseDownEvent, _, _| {
                this.w.tab_menu_open_at_press = this.w.tab_menu.is_open();
            }))
            .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                if std::mem::take(&mut this.w.tab_menu_open_at_press) {
                    this.w.tab_menu = crate::ui::popup::Popup::default();
                    cx.notify();
                    return;
                }
                // What it opens goes into this pane (see `Sessions::activate`).
                this.focus_strip(at, window, cx);
                let x = event.position().x;
                this.open_new_tab_menu(&item, x, at, window, cx);
            }))
            .into_any_element()
    }

    /// The + menu: the kinds of Session the Host offers, in tab order, then those it doesn't,
    /// then Edit sessions…. One it offers opens its main tab, or another of its kind while that
    /// one is connected (a desktop only ever has its main tab); one it doesn't offer opens its
    /// settings.
    fn open_new_tab_menu(&mut self, item: &ItemKey, x: gpui::Pixels, at: StripAt, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        let ItemKey::Host { project, host } = item.clone() else {
            if let Some(shell) = self.item_for_key(item) {
                self.activate_item(shell, true, window, cx);
            }
            return;
        };
        let Some(saved) = self.library.host(&host).cloned() else { return };
        // Read now: the menu's builder must not read the Workspace (see `nav::open_row_menu`).
        let live_main: Vec<Protocol> = Protocol::ALL
            .into_iter()
            .filter(|&protocol| self.sessions.main_of(item, protocol).and_then(|id| self.sessions.get(id)).is_some_and(|s| s.is_live()))
            .collect();
        let ws = cx.entity().downgrade();
        // Shortcut hints resolve against the Workspace (see `toggle_main_menu`).
        let workspace_focus = self.w.focus.clone();
        // Below the row it is in, as from the title bar.
        let below = self.w.tab_strip.below(at).y;
        let below = if below > px(0.) { below } else { px(TITLE_BAR_HEIGHT) };
        let position = gpui::point(x - px(12.), below - px(4.));
        self.w.tab_menu = crate::ui::popup::Popup::open(position, Self::tab_menu_of, window, cx, move |menu, _, _| {
            let mut menu = menu.action_context(workspace_focus).min_w(px(200.));
            // What it offers, in tab order, then what it could: a group each, so the list
            // reads the same however many kinds there are.
            let (offered, not_offered): (Vec<Protocol>, Vec<Protocol>) = Protocol::ALL.into_iter().partition(|&protocol| saved.offers(protocol));
            for protocol in offered {
                let (pr, hr) = (project.clone(), host.clone());
                let another = live_main.contains(&protocol) && !protocol.is_desktop();
                let label = match (another, protocol) {
                    (true, Protocol::Ssh) => "New terminal",
                    (true, Protocol::Telnet) => "New Telnet tab",
                    (true, Protocol::Ftp) => "New FTP tab",
                    (true, _) => "New files tab",
                    (false, _) => protocol.session_label(),
                };
                let item = menu_item(label, Some(protocol.icon()), &ws, move |this, window, cx| this.open_kind(&pr, &hr, protocol, another, window, cx));
                // Ctrl+Shift+T opens another terminal: the same as this entry.
                menu = menu.item(if another && protocol == Protocol::Ssh { item.action(Box::new(NewSession)) } else { item });
            }
            if !not_offered.is_empty() {
                menu = menu.separator();
            }
            for protocol in not_offered {
                let (pr, hr) = (project.clone(), host.clone());
                menu = menu.item(menu_item(format!("Set up {}…", protocol.session_label()), Some(protocol.icon()), &ws, move |this, window, cx| {
                    this.set_up_session(pr.clone(), hr.clone(), protocol, window, cx)
                }));
            }
            menu.separator().item(menu_item("Edit sessions…", Some("layers"), &ws, move |this, window, cx| {
                this.edit_host_sessions(project.clone(), host.clone(), window, cx)
            }))
        });
        cx.notify();
    }

    /// The window's title bar, drawn by Komando so it matches the app: the sidebar toggle,
    /// sidebar, the active Session's strip over the terminal, and the window buttons. Its
    /// background is the canvas, so on Windows Mica shows through it like everywhere else.
    /// `minimal` (the unlock screen) shows only the window buttons.
    pub(super) fn render_title_bar(&self, minimal: bool, p: AppPalette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let nudge = px(if window_frame::visible(window) { TITLE_BAR_NUDGE } else { 0. });
        let strip = match (&self.w.page, minimal) {
            (Page::Sessions, false) => self.render_title_strip(p, window, cx),
            _ => None,
        };
        div()
            .id("title-bar")
            .h(px(TITLE_BAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            // No background of its own: the window's is behind it already, and a second coat of
            // a translucent canvas (Mica, Transparent) would make the bar darker than the rest.
            // No cover for DWM's own caption buttons is needed either: with Mica on, the window
            // has no native caption for DWM to draw them in (see `platform::set_backdrop`).
            // Windows: the bar is the window's caption, so dragging, double-click to maximize
            // and snapping work as with any window. Buttons inside take their clicks.
            .window_control_area(WindowControlArea::Drag)
            .when(cfg!(not(windows)), |el| {
                el.on_mouse_down(MouseButton::Left, |event, window, _| {
                    // Double-click zooms (or does what the user set in macOS' settings).
                    if event.click_count == 2 { window.titlebar_double_click() } else { window.start_window_move() }
                })
            })
            .child(
                div()
                    .when(self.w.sidebar_visible || minimal, |el| el.w(px(self.sidebar_width(window) + ISLAND_GAP * 2.)))
                    .flex_shrink_0()
                    .h_full()
                    .pt(nudge)
                    .pl(px(ISLAND_GAP + 8. + TRAFFIC_LIGHTS_WIDTH))
                    .pr(px(ISLAND_GAP))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(!minimal, |el| el.children(self.render_main_menu_buttons(p, cx)))
                    .when(crate::elevate::is_elevated(), |el| el.child(admin_badge(p))),
            )
            .child(div().flex_1().min_w_0().h_full().pt(nudge).flex().items_center().children(strip))
            // macOS has its traffic lights instead.
            .when(!cfg!(target_os = "macos"), |el| el.child(window_controls(p, window)))
            .into_any_element()
    }

    /// The terminal area: the active Session, or the two of its split side by side. It is
    /// also where sidebar items are dropped to open them beside the Session shown.
    pub(super) fn render_main(&self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let content = match (self.active_entry(), self.sessions.shown_split()) {
            (None, _) => self.render_empty(p, cx),
            (Some(_), Some(split)) => {
                let ratio = self.sessions.split_ratio();
                let mut panes: Vec<AnyElement> = [(split.left, ratio), (split.right, 1. - ratio)]
                    .into_iter()
                    .zip([Side::Left, Side::Right])
                    .filter_map(|((id, share), side)| self.render_pane(id, Some(share), Some(side), p, window, cx))
                    .collect();
                if panes.len() == 2 {
                    panes.insert(1, self.render_split_divider(p, window, cx));
                }
                div().flex_1().min_w_0().h_full().flex().children(panes).into_any_element()
            }
            (Some(entry), None) => self.render_pane(entry.id(), None, None, p, window, cx).unwrap_or_else(|| div().into_any_element()),
        };
        div()
            .id("main-area")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .child(content)
            .children(self.render_drop_overlay(cx))
            .on_drag_move(cx.listener_in(|this, event: &gpui::DragMoveEvent<DraggedItem>, _, cx| this.drag_over_main(event, cx)))
            .on_drag_move(cx.listener_in(|this, event: &gpui::DragMoveEvent<split::SplitDivider>, _, cx| this.drag_split_divider(event, cx)))
            .on_drop(cx.listener_in(|this, dragged: &DraggedItem, window, cx| this.drop_on_main(dragged, window, cx)))
            .into_any_element()
    }

    /// One Session: its terminal or desktop, or a Files Session's browser once connected. In a
    /// split, `share` is its part of the width, `side` where it is, and a press anywhere in the
    /// pane activates it. A pane of a split has its own row of tabs over it (ADR 0030).
    pub(super) fn render_pane(
        &self, id: usize, share: Option<f32>, side: Option<Side>, p: AppPalette, window: &Window, cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pane = self.render_pane_content(id, share, p, window, cx)?;
        let Some(side) = side else { return Some(pane) };
        let focused = self.sessions.active() == Some(id);
        // Over the pane, unless the title bar has room for it (see `split_rows_in_title`).
        let row = (!self.split_rows_in_title(window)).then(|| {
            let width = (self.terminal_area_width(window) - ISLAND_GAP) * share.unwrap_or(1.);
            div().flex_shrink_0().h(px(PANE_TABS_HEIGHT)).flex().child(self.render_pane_row(id, side, width, p, cx))
        });
        let mut column = div()
            .id(("pane-column", id))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .children(row)
            .child(div().flex_1().min_h_0().flex().child(pane));
        // Both panes grow from nothing, each by its share: the divider sets how the width splits.
        if let Some(share) = share {
            column.style().flex_grow = Some(share);
        }
        Some(
            column
                .when(!focused, |el| {
                    el.capture_any_mouse_down(cx.listener_in(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        if this.sessions.active() != Some(id) && !this.modal_open(cx) {
                            this.activate(id, window, cx);
                        }
                    }))
                })
                .into_any_element(),
        )
    }

    /// What a pane shows, without the row of tabs a split gives it.
    fn render_pane_content(&self, id: usize, share: Option<f32>, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let entry = self.sessions.get(id)?;
        if self.sessions.shown_elsewhere(id).is_some() {
            let placeholder = self.render_shown_elsewhere(id, p, cx);
            return Some(div().id(("pane", id)).flex_1().min_w_0().h_full().flex().child(placeholder).into_any_element());
        }
        let term_bg = cx.global::<Appearance>().term.background_hsla();
        let browser = entry.ui.browsing(entry.status(), cx).cloned();
        let session = match &browser {
            Some(browser) => {
                // Narrow panes drop columns: the browser goes by the pane's width.
                let window_width = f32::from(window.bounds().size.width);
                let area = window_width - ISLAND_GAP * 2. - if self.w.sidebar_visible { self.sidebar_width(window) + ISLAND_GAP } else { 0. };
                let width = share.map_or(area, |share| (area - ISLAND_GAP) * share);
                // "Terminal here" follows the Host's settings, edited while the files are open.
                // An FTP server's folders aren't the SSH server's.
                let terminal = matches!(entry.kind(), SessionKind::Files { .. })
                    && entry.kind().host_id().and_then(|h| self.library.host(h)).is_some_and(|h| h.offers(Protocol::Ssh));
                browser.update(cx, |b, _| {
                    b.width = width;
                    b.terminal = terminal;
                });
                island(p).flex_1().min_w_0().h_full().bg(p.sidebar).overflow_hidden().child(browser.clone())
            }
            None => island(p)
                .when(matches!(&entry.ui.view, SessionView::Terminal(_)), |el| el.border_color(p.border.blend(p.text.opacity(0.18))))
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(term_bg)
                .overflow_hidden()
                .flex()
                .child(div().flex_1().min_w_0().h_full().map(|el| match &entry.ui.view {
                    SessionView::Terminal(view) => el.child(view.clone()),
                    SessionView::Desktop(view) => el.child(view.clone()),
                })),
        };
        Some(
            div()
                .id(("pane", id))
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .child(session)
                .into_any_element(),
        )
    }

    fn render_empty(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        if self.library.projects.is_empty() && self.library.hosts.is_empty() {
            return self.render_welcome(p, cx);
        }
        // A new window, or one whose Session closed, shows none while others are open.
        let status = match self.sessions.iter().next() {
            Some(_) => "No session shown here. Open sessions are in the sidebar.",
            None => "No open sessions.",
        };
        island(p)
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .bg(p.background)
            .child(wordmark(34., p.text))
            .child(div().text_size(px(13.)).text_color(p.text_muted).child(status))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("empty-connect", "Quick connect", ButtonKind::Primary, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.open_picker(window, cx))),
                    )
                    .child(
                        button("empty-project", "New project", ButtonKind::Secondary, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.open_new_project(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// The start screen, shown until the first project or connection exists: what Komando is,
    /// and one click to add a server or open a local shell.
    fn render_welcome(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let shells = welcome_shells(self.library.standalone_shells().into_iter().filter(|s| !s.hidden).collect());
        let hero = |id: SharedString, icon: &str, label: String, kind: ButtonKind| {
            icon_text_button(id, icon, label, kind, p).h(px(44.)).px(px(20.)).gap(px(10.)).rounded(p.corner(10.)).text_size(px(14.))
        };
        let mut actions = vec![
            hero("welcome-add".into(), "plus", "Add host".into(), ButtonKind::Primary)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.open_new_host(String::new(), window, cx)))
                .into_any_element(),
            hero("welcome-project".into(), "folder-plus", "New project".into(), ButtonKind::Secondary)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.open_new_project(window, cx)))
                .into_any_element(),
        ];
        for (label, shell) in shells {
            let icon = crate::icons::shell_icon(&shell);
            actions.push(
                hero(SharedString::from(format!("welcome-shell-{label}")), icon, label, ButtonKind::Secondary)
                    .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                        this.activate_item(SidebarItem::Shell { project: None, shell: shell.clone() }, false, window, cx)
                    }))
                    .into_any_element(),
            );
        }
        island(p)
            .flex_1()
            .h_full()
            .px(px(32.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(p.background)
            .child(wordmark(60., p.text))
            .child(div().mt(px(40.)).flex().flex_wrap().justify_center().gap(px(12.)).children(actions))
            .into_any_element()
    }

    /// The active Session's open question (a password, a host key…) as a modal over the whole
    /// window: the sidebar and the rest are blocked until it is answered. A press on the
    /// backdrop gives the keyboard back to the question. A dialog you opened yourself comes
    /// first; the question waits behind it.
    pub(super) fn render_prompt_modal(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.w.overlay.is_some() {
            return None;
        }
        // A Remote Desktop asks inside its own pane.
        let view = self.active_entry()?.ui.view.terminal()?.clone();
        let card = view.update(cx, |view, cx| view.prompt_modal(cx))?;
        Some(
            div()
                .id("prompt-backdrop")
                .absolute()
                .occlude()
                // Below the title bar, as for the other dialogs.
                .top(px(TITLE_BAR_HEIGHT))
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.))
                .bg(alpha(0x000000, if p.dark { 0.5 } else { 0.2 }))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    view.update(cx, |view, cx| view.focus_prompt(window, cx));
                })
                .child(card)
                .into_any_element(),
        )
    }
}
