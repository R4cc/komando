//! The sidebar's Host and shell rows and their menus, and the menu of a Session's tab.

use super::*;

impl Workspace {
    /// The Host last clicked whose Session waits for the Vault, while what was shown then
    /// still is: its row stands selected, as it would once open, instead of the shown one's.
    fn waiting_to_open(&self) -> Option<ItemKey> {
        match self.pending_here().rev().find(|job| matches!(job, Pending::Open { .. }))? {
            Pending::Open { project_id, host_id, shown, .. } if *shown == self.sessions.active() => {
                Some(ItemKey::Host { project: project_id.clone(), host: host_id.clone() })
            }
            _ => None,
        }
    }

    /// What an item's row shows, worked out from its Sessions.
    pub(super) fn item_state(&self, key: &ItemKey) -> ItemState<'_> {
        let sessions: Vec<&SessionEntry> = self.sessions_of(key).collect();
        // The row stands for a Session only while it is the item's only one.
        let main = match sessions[..] {
            [only] => Some(only),
            _ => None,
        };
        let active = match self.waiting_to_open() {
            Some(waiting) => waiting == *key,
            None => sessions.iter().any(|s| Some(s.id()) == self.sessions.active()),
        };
        // Shown in the other half of the split: lit, more faintly than the active row.
        let split = self.sessions.shown_split();
        let beside = !active && sessions.iter().any(|s| split.is_some_and(|split| split.contains(s.id())));
        // The item's state: live if any Session is, connecting if any is on the way.
        let any = |f: fn(&Status) -> bool| sessions.iter().any(|s| f(s.status()));
        let status = if sessions.is_empty() {
            None
        } else if any(|s| matches!(s, Status::Connected)) {
            Some(Status::Connected)
        } else if any(|s| matches!(s, Status::Connecting)) {
            Some(Status::Connecting)
        } else {
            Some(main.map_or_else(|| Status::Disconnected(String::new()), |s| s.status().clone()))
        };
        let live = matches!(status, Some(Status::Connected | Status::Connecting));
        // What needs a look goes first, even beside a connected Session: one that couldn't
        // connect (ringed in red), then one connecting.
        let failed_session = sessions.iter().find(|s| s.failed());
        let failed = failed_session.is_some();
        let status = match failed_session {
            Some(s) => Some(s.status().clone()),
            None if any(|s| matches!(s, Status::Connecting)) => Some(Status::Connecting),
            None => status,
        };
        let busy = !active && !beside && sessions.iter().any(|s| self.sessions.busy_out_of_sight(s));
        // In a split that stays while another Session is shown: linked to the other half.
        let remembered = self.sessions.split();
        let linked = sessions.iter().find_map(|s| remembered.and_then(|split| split.other(s.id())));
        ItemState { sessions, main, beside, linked, status, live, busy, failed, active }
    }

    /// The menu of an item's row: its right-click menu, and the one its ⋯ button and
    /// Shift+F10 open.
    pub(super) fn item_menu(
        &self,
        item: &SidebarItem,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static {
        let key = item.key();
        let state = self.item_state(&key);
        self.item_menu_with_state(item, &key, &state, cx)
    }

    fn item_menu_with_state(
        &self,
        item: &SidebarItem,
        key: &ItemKey,
        state: &ItemState<'_>,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static + use<> {
        let ItemState { sessions, main, linked, .. } = state;
        let session_id = main.map(|s| s.id());
        let sessions_live = main.is_some_and(|s| s.is_live());
        let open_session = self.sessions.item_session(key).and_then(|id| sessions.iter().copied().find(|s| s.id() == id));
        let open_live = open_session.is_some_and(|s| s.is_live());
        let open_id = open_session.map(|s| s.id());
        // A dropped Session reconnects in place: "Reconnect", as its tab's menu and the
        // title bar say.
        let open_dropped = open_session.is_some_and(|s| !s.is_live());
        let visible = self.w.page == Page::Sessions && open_session.is_some_and(|s| {
            self.sessions.shown_elsewhere(s.id()).is_none()
                && (Some(s.id()) == self.sessions.active() || self.sessions.shown_split().is_some_and(|split| split.contains(s.id())))
        });
        let sidebar_focus = self.w.nav.focus.clone();
        let ws = cx.entity().downgrade();
        let menu_item_src = item.clone();
        let menu_key = key.clone();
        // What "Close all" acts on: every Session, live or dropped (see `end_item_sessions`).
        let count = sessions.len();
        // Beside the Session shown, unless that is the one this would show.
        let can_split = self.sessions.can_place(key, None, Side::Right);
        let history = self.keeps_command_history();
        let completion_ids: Vec<usize> = sessions.iter().map(|s| s.id()).collect();
        let linked = linked.is_some();
        let serial = self.serial_menu_items(key, cx);
        move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            let item = menu_item_src.clone();
            let (open, another, elsewhere) = (item.clone(), item.clone(), item.clone());
            // Hint the sidebar's row actions, rather than global New/Close, which act on
            // the active Session and may belong to a different Host. Keep click handlers
            // bound to this menu's item regardless of the keyboard cursor's position.
            let mut menu = menu.action_context(sidebar_focus.clone());
            let terminal = match &item {
                SidebarItem::Host { host, .. } => host.offers(Protocol::Ssh).then_some("New terminal"),
                SidebarItem::Shell { .. } => Some("New session"),
                SidebarItem::Serial(_) => None,
            };
            if let Some(label) = terminal {
                menu = menu.item(
                    menu_item(label, Some("plus"), &ws, move |this, window, cx| this.activate_item(another.clone(), true, window, cx))
                        .action(Box::new(nav::NavOpenAnother)),
                );
            }
            if can_split {
                let split_key = menu_key.clone();
                menu = menu.item(menu_item("Open in split view", None, &ws, move |this, window, cx| {
                    this.open_in_split(&split_key, None, Side::Right, window, cx)
                }));
            }
            if linked {
                menu = menu.item(menu_item("Close split view", Some("columns-2"), &ws, |this, window, cx| this.close_split(window, cx)));
            }
            // Its Session moves to a new window; without one, it opens in one.
            menu = menu.item(menu_item("Open in new window", Some("square-arrow-out-up-right"), &ws, move |this, window, cx| {
                match open_id {
                    Some(id) => this.move_to_new_window(id, None, window, cx),
                    None => this.open_item_in_new_window(elsewhere.clone(), window, cx),
                }
            }));
            // A dropped Session still needs Connect, even with its retained output visible.
            if !open_live || !visible {
                let label = if open_live {
                    "Show session"
                } else if open_dropped {
                    "Reconnect"
                } else {
                    "Connect"
                };
                menu = menu.item(menu_item(label, None, &ws, move |this, window, cx| {
                    this.activate_item(open.clone(), false, window, cx)
                }));
            }
            if count > 1 {
                let all = menu_key.clone();
                menu = menu.item(menu_item(format!("Close all {count} sessions"), None, &ws, move |this, window, cx| {
                    this.end_item_sessions(&all, false, window, cx)
                }));
            }
            if let Some(id) = session_id {
                let live = sessions_live;
                if live {
                    menu = live_session_items(menu, id, true, &ws);
                } else {
                    menu = menu.item(
                        menu_item("Close session", None, &ws, move |this, window, cx| this.end_session(id, EndRequest::CloseNow, window, cx))
                            .action(Box::new(nav::NavDelete)),
                    );
                }
            }
            menu = notifications::completion_menu(menu, &ws, &completion_ids, cx);
            if let Some(serial) = &serial {
                menu = serial(menu, window, cx);
            }
            if let SidebarItem::Host { project, host } = &item {
                let (pa, ha) = (project.id.clone(), host.id.clone());
                let (pb, hb) = (project.id.clone(), host.id.clone());
                let (pd, hd) = (project.id.clone(), host.id.clone());
                let hc = host.id.clone();
                // Each kind of Session it offers, as its tabs do. Setting one up is the tab
                // bar's + (ADR 0020).
                menu = menu.separator();
                for protocol in host.sessions() {
                    let (pr, hr) = (project.id.clone(), host.id.clone());
                    let label = match protocol {
                        Protocol::Ssh => "Open terminal".to_string(),
                        Protocol::Sftp => "Open files".to_string(),
                        desktop => format!("Open {}", desktop.label()),
                    };
                    menu = menu.item(menu_item(label, Some(protocol.icon()), &ws, move |this, window, cx| {
                        this.open_kind(&pr, &hr, protocol, false, window, cx)
                    }));
                }
                menu = menu
                    .separator()
                    .item(
                        menu_item("Edit host…", None, &ws, move |this, window, cx| this.open_edit_host(pa.clone(), ha.clone(), window, cx))
                            .action(Box::new(nav::NavEdit)),
                    )
                    .item(menu_item("Duplicate host…", None, &ws, move |this, window, cx| {
                        this.duplicate_host(pd.clone(), hd.clone(), window, cx)
                    }))
                    .item(menu_item("Copy address", None, &ws, move |this, _, cx| this.copy_host_address(&pb, &hb, cx)));
                if history {
                    let hh = host.id.clone();
                    menu = menu.item(menu_item("Command history…", None, &ws, move |this, window, cx| {
                        this.open_history(&hh, window, cx)
                    }));
                }
                menu = menu
                    .separator()
                    .item(
                        menu_item("Delete host…", Some("trash"), &ws, move |this, _, cx| this.confirm_delete_host(hc.clone(), cx))
                            .action(Box::new(nav::NavDeleteHost)),
                    );
            }
            // In an elevated window every Session is elevated already.
            // Windows only: elsewhere there is no administrator mode to start a shell in.
            if let SidebarItem::Shell { project, shell } = &item
                && cfg!(windows)
                && !crate::elevate::is_elevated()
            {
                let (project, name) = (project.as_ref().map(|p| p.id.clone()), shell.name.clone());
                let enabled = !crate::platform::is_packaged();
                menu = menu.separator().item(menu_item("Run as administrator", None, &ws, move |this, window, cx| {
                    if enabled {
                        this.run_as_admin(project.clone(), name.clone(), window, cx);
                    }
                }).disabled(!enabled));
            }
            menu
        }
    }

    /// One sidebar item: a Host or shell, never its Sessions, which are tabs in the title bar
    /// (ADR 0020).
    ///
    /// Live items are bright with a status dot; idle ones are dimmed; a dropped Session
    /// that still holds its output shows a hollow ring until it is reconnected or discarded.
    /// With several Sessions open the row says how many instead of its dot, unless one needs
    /// a look.
    pub(super) fn render_item(&self, item: &SidebarItem, color: Hsla, indent: f32, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let key = item.key();
        let state = self.item_state(&key);
        let item_menu = self.item_menu_with_state(item, &key, &state, cx);
        let ItemState { sessions, main, beside, linked, status, live, busy, failed, active } = state;
        let icon = item.icon();
        let icon_size = if matches!(item, SidebarItem::Shell { .. }) { 16. } else { 15. };
        let icon_color = item.icon_color(&icon, if active || live { color } else { p.text_faint }, p);

        let item_for_click = item.clone();
        let click_key = key.clone();
        let focused = self.nav_focus_on(&NavTarget::Item(key.clone()));
        let menu_open = self.row_menu_open(&NavTarget::Item(key.clone()));
        let dragged = self.dragged(item, None, color);
        // Shell identities stay clear while idle; their labels and status carry activity.
        let dim = !(active || live) && is_artwork(&icon) && matches!(item, SidebarItem::Host { .. });
        // A Serial Port's adapter, or that its cable is out: it is dimmed then.
        let (detail, unplugged) = match item {
            SidebarItem::Serial(port) => (port.detail().filter(|d| *d != port.name), port.unplugged && !live),
            _ => (None, false),
        };
        let show_status = status.is_some();
        // The row's Sessions close from the row: its status dot (or count) turns into × on
        // hover, and a middle-click closes them, as Settings → Close from the sidebar says.
        // With several, both close all of them, asking first as "Close all" does.
        let quick_close = self.settings.quick_close;
        let row_close = match main {
            Some(s) => show_status.then_some(RowClose::Session(s.id())),
            None => (sessions.len() > 1).then(|| RowClose::All(key.clone())),
        };
        let hover_close = row_close.clone().filter(|_| quick_close.on_hover());
        let middle_close = row_close.filter(|_| quick_close.on_middle_click());
        let close_tip: SharedString =
            if sessions.len() > 1 { format!("Close all {} sessions", sessions.len()).into() } else { "Close session".into() };
        // Several Sessions, none needing a look: how many, in place of the dot.
        let count = (sessions.len() > 1 && matches!(status, Some(Status::Connected)) && !busy).then_some(sessions.len());
        // Every row keeps the state's slot at its end, empty without a Session: the status dots
        // of all rows line up in one column with the Project chevrons and the header's button.
        let trailing: f32 = TRAILING_SLOT + 4.;
        let pad_right = TRAILING_PAD;
        let more = self.menu_popover(
            SharedString::from(format!("more-{key:?}")),
            NavTarget::Item(key.clone()),
            MenuTrigger::new(
                row_action_button(SharedString::from(format!("more-button-{key:?}")), "ellipsis", p)
                    .aria_label("More actions")
                    .size(px(24.))
                    .tooltip(|window, cx| Tooltip::new("More actions").build(window, cx)),
            ),
            cx,
        );
        let label_color = if active { p.active_text } else if live { p.text } else { p.text_muted };
        div()
            .id(SharedString::from(format!("item-{key:?}")))
            .group("item-row")
            .role(gpui::Role::TreeItem)
            .aria_label(match &detail {
                Some(detail) => format!("{}, {detail}", item.label()),
                None => item.label().to_string(),
            })
            .aria_level(if indent > 10. { 2 } else { 1 })
            .aria_selected(active)
            // Also the size of its right-click menu, which inherits it.
            .text_size(px(13.))
            .relative()
            .h(px(34.))
            // A nested row's highlight starts inside its Project's, so the tree reads as one.
            .when(indent > 10., |el| el.ml(px(NESTED_INSET)))
            .pl(px(if indent > 10. { indent - NESTED_INSET } else { indent }))
            .pr(px(pad_right))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(p.corner(8.))
            .cursor_pointer()
            .when(active, |el| el.bg(p.active).text_color(p.active_text))
            .when(!active, |el| el.hover(|s| s.bg(p.hover)))
            .when(beside && !active, |el| el.bg(p.hover))
            .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                this.nav_clicked(NavTarget::Item(click_key.clone()), cx);
                this.activate_item(item_for_click.clone(), event.modifiers().control, window, cx)
            }))
            .when_some(middle_close, |el, close| {
                el.on_aux_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                    if event.is_middle_click() {
                        cx.stop_propagation();
                        this.close_row(&close, window, cx);
                    }
                }))
            })
            // Drag it onto the terminal area to open it beside, or onto another Project.
            .on_drag(dragged, self.drag_preview(cx))
            .when(unplugged, |el| el.opacity(0.75))
            .child(
                div()
                    .flex_shrink_0()
                    .when(dim, |el| el.opacity(0.55))
                    .child(icon_el(&icon, icon_size, icon_color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink_1()
                            // Its name keeps its room before the port's details do.
                            .when(detail.is_some(), |el| el.flex_shrink_0().max_w(gpui::relative(0.7)))
                            .truncate()
                            .text_color(label_color)
                            .when(!active, |el| el.group_hover("item-row", |s| s.text_color(p.hover_text)))
                            .child(item.label().to_string()),
                    )
                    .when_some(detail, |el, detail| {
                        el.child(
                            div()
                                .min_w_0()
                                .flex_shrink(100.)
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if active { p.active_text.opacity(0.75) } else { p.text_faint })
                                .child(detail),
                        )
                    })
                    .children(linked.and_then(|partner| {
                        self.split_link(partner, if active { p.active_text.opacity(0.75) } else { p.text_faint })
                    })),
            )
            // The state stays put while the row's actions show beside it, in a slot that is
            // always there, empty without a Session.
            .child(
                div()
                    .id("item-status")
                    .relative()
                    .flex_shrink_0()
                    .min_w(px(TRAILING_SLOT))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(show_status, |el| {
                        el.child(
                            div()
                                .when(hover_close.is_some(), |el| el.group_hover("item-row", |s| s.invisible()))
                                .map(|el| match count {
                                    Some(count) => el
                                        .whitespace_nowrap()
                                        .text_size(px(11.))
                                        .font_weight(crate::theme::MEDIUM)
                                        .text_color(if active { p.active_text.opacity(0.75) } else { p.text_faint })
                                        .child(count.to_string()),
                                    None => el.child(status_indicator(
                                        SharedString::from(format!("activity-{key:?}")),
                                        status.as_ref(),
                                        busy,
                                        self.activity_phase(),
                                        failed,
                                        p,
                                    )),
                                }),
                        )
                    })
                    .when_some(hover_close, |el, close| {
                        let tip = close_tip.clone();
                        let button_id = match &close {
                            RowClose::Session(id) => SharedString::from(format!("row-close-{id}")),
                            RowClose::All(key) => SharedString::from(format!("row-close-all-{key:?}")),
                        };
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px((TRAILING_SLOT - 20.) / 2.))
                                .invisible()
                                .group_hover("item-row", |s| s.visible())
                                .child(
                                    close_button(button_id, 20., p)
                                        .aria_label(tip.clone())
                                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                                        .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.close_row(&close, window, cx);
                                        })),
                                ),
                        )
                    }),
            )
            .child(
                // Just ⋯: another Session, disconnecting and the other kinds of Session are in
                // the menu (⋯ or a right-click), the title bar's tabs and their +, and Ctrl+click,
                // which keeps the row calm.
                // Opaque sidebar color under the row's translucent hover color, so the
                // buttons' backdrop matches the row and covers the end of a long label. Also
                // shown on the keyboard cursor's row, and while its menu is open.
                div()
                    .absolute()
                    .id("item-hover-actions")
                    .right(px(pad_right + trailing))
                    .top(px(5.))
                    .rounded(p.corner(7.))
                    .bg(p.sidebar)
                    .when(!(menu_open || focused), |el| el.invisible().group_hover("item-row", |s| s.visible()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .rounded(p.corner(7.))
                            .bg(if active { p.active } else { p.hover })
                            .child(more),
                    ),
            )
            .when(focused, |el| el.child(focus_ring(p.corner(8.), p)))
            .context_menu(item_menu)
            .into_any_element()
    }

    /// Close what a sidebar row's × or middle-click closes: its one Session, or all of them.
    fn close_row(&mut self, close: &RowClose, window: &mut Window, cx: &mut Context<Self>) {
        match close {
            RowClose::Session(id) => self.end_session(*id, EndRequest::Close, window, cx),
            RowClose::All(key) => self.close_row_sessions(key, window, cx),
        }
    }

    /// The link on a sidebar row whose Session is in the remembered split, shown or not: the
    /// split stays while another Session is shown and comes back with either of its two. Its
    /// tooltip names the Session on the other side.
    pub(super) fn split_link(&self, partner: usize, color: Hsla) -> Option<AnyElement> {
        let name = self.sessions.display_name(self.sessions.get(partner)?);
        let tip: SharedString = format!("In split view with {name}").into();
        Some(
            div()
                .id("split-link")
                .flex_shrink_0()
                .aria_label(tip.clone())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(icon_el("link-2", 12., color))
                .into_any_element(),
        )
    }

    /// The menu of a Session's tab.
    pub(super) fn session_menu(&self, id: usize, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static {
        let ws = cx.entity().downgrade();
        let session = self.sessions.get(id);
        let dropped = session.is_some_and(|s| !s.is_live());
        // Drawn in another window, it moves here; otherwise it goes on to a new one.
        let elsewhere = self.sessions.shown_elsewhere(id).is_some();
        // A terminal's Host's files, in their own tab.
        let files = session.and_then(|s| match (s.kind(), s.item()) {
            (SessionKind::Ssh { host_id }, ItemKey::Host { project, .. }) if self.library.host(host_id).is_some_and(|h| h.offers(Protocol::Sftp)) => {
                Some((project.clone(), host_id.clone()))
            }
            _ => None,
        });
        let in_split = self.sessions.in_split(id);
        let serial = session.filter(|s| matches!(s.kind(), SessionKind::Serial { .. })).and_then(|s| self.serial_menu_items(s.item(), cx));
        // Telnet's break, which a console server passes on to the device as a serial line's.
        let telnet_break = session.is_some_and(|s| matches!(s.kind(), SessionKind::Telnet { .. }) && matches!(s.status(), Status::Connected));
        move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            // No key hints: the sidebar's F2 and Delete act on its cursor's row, not this tab.
            let mut menu = menu;
            if let Some((project, host)) = files.clone() {
                menu = menu.item(menu_item("Open files", Some("folder"), &ws, move |this, window, cx| {
                    this.open_kind(&project, &host, Protocol::Sftp, false, window, cx)
                }));
            }
            if in_split {
                menu = menu.item(menu_item("Close split view", Some("columns-2"), &ws, |this, window, cx| this.close_split(window, cx)));
            }
            menu = menu.separator();
            let mut menu = if dropped {
                menu.item(menu_item("Reconnect", Some("refresh-cw"), &ws, move |this, window, cx| {
                    this.activate(id, window, cx);
                    this.reconnect(id, window, cx);
                }))
                .item(menu_item("Close session", None, &ws, move |this, window, cx| this.end_session(id, EndRequest::CloseNow, window, cx)))
            } else {
                live_session_items(menu, id, false, &ws)
            };
            if let Some(serial) = &serial {
                menu = serial(menu, window, cx);
            }
            if telnet_break {
                menu = menu.separator().item(menu_item("Send break", Some("zap"), &ws, move |this, _, cx| this.send_break(id, cx)));
            }
            menu = menu.separator();
            if elsewhere {
                menu = menu.item(menu_item("Show here", None, &ws, move |this, window, cx| this.show_here(id, window, cx)));
            }
            menu = menu.item(menu_item("Move to new window", Some("square-arrow-out-up-right"), &ws, move |this, window, cx| {
                this.move_to_new_window(id, None, window, cx)
            }));
            notifications::completion_menu(menu, &ws, &[id], cx)
        }
    }

    /// Open a Local Shell in a new, elevated Komando window. Windows asks for consent (UAC)
    /// first; saying no there leaves everything as it was. See `crate::elevate`.
    fn run_as_admin(&mut self, project: Option<String>, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let parent = crate::platform::window_handle(window);
        let (tx, rx) = futures::channel::oneshot::channel();
        let label = name.clone();
        // The call blocks until the prompt is answered; this window keeps drawing meanwhile.
        std::thread::spawn(move || {
            let _ = tx.send(crate::elevate::open_shell_elevated(parent, project.as_deref(), &name));
        });
        cx.spawn(async move |this, cx| {
            let Ok(outcome) = rx.await else { return };
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(crate::elevate::Outcome::Started) => {
                    this.show_toast(format!("{label} opens as administrator in a new window."), cx)
                }
                Ok(crate::elevate::Outcome::Canceled) => {}
                Err(err) => {
                    log::error!("run as administrator: {err:#}");
                    this.show_toast(format!("Couldn't run {label} as administrator: {err:#}"), cx)
                }
            });
        })
        .detach();
    }
}

/// What a sidebar row's × and middle-click close.
#[derive(Clone)]
enum RowClose {
    /// The row's only Session.
    Session(usize),
    /// Every Session of the row's item.
    All(ItemKey),
}
