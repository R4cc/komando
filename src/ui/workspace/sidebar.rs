//! The sidebar: its rows, Projects and their menus.

use super::*;

/// One window's sidebar as a view of its own: a frame that only a Session asked for (its output,
/// a blinking cursor) replays the sidebar instead of building and laying it out again, which is
/// most of the window's work.
///
/// All it shows is the Workspace's, so every `cx.notify` there draws it anew. A change to what
/// it shows without a notify stays unseen until the next one.
pub(super) struct SidebarView {
    workspace: gpui::WeakEntity<Workspace>,
    _changes: Subscription,
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count("sidebar render");
        let p = cx.global::<Appearance>().app;
        self.workspace
            .update(cx, |this, cx| {
                this.enter(window, cx);
                this.render_sidebar(p, window, cx)
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Workspace {
    /// The sidebar beside the Sessions, the last frame's again when nothing in it changed.
    pub(super) fn sidebar_beside(&mut self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // gpui leaves replayed views out of the accessibility tree: with a screen reader
        // listening, every frame builds the sidebar. Also build it directly while a popover
        // (unlock password input/animation or row menu) or a drag is active in the sidebar.
        let replays = !window.is_a11y_active()
            && self.w.unlock.is_none()
            && self.w.nav.menu.is_none()
            && !cx.has_active_drag();
        if !replays {
            return self.render_sidebar(p, window, cx);
        }
        let workspace = cx.entity();
        let view = self.w.sidebar_view.get_or_insert_with(|| {
            cx.new(|cx| SidebarView {
                workspace: workspace.downgrade(),
                _changes: cx.observe(&workspace, |_, _, cx| cx.notify()),
            })
        });
        let view = view.clone();
        // A cached view takes its size from here, not from what it draws.
        let size = gpui::StyleRefinement::default().w(px(self.sidebar_width(window))).h_full().flex_shrink_0();
        view.cached(size).into_any_element()
    }

    /// What the sidebar shows now, in words, to compare with what it was drawn from.
    #[cfg(test)]
    pub(super) fn sidebar_state(&self, cx: &App) -> String {
        let rows = self.sidebar_items().into_iter().map(|item| {
            let state = self.item_state(&item.key());
            let sessions: Vec<_> = state.sessions.iter().map(|s| s.id()).collect();
            let flags = (state.live, state.busy, state.failed, state.active, state.beside, state.linked);
            format!("{:?} {} {} {sessions:?} {:?} {flags:?}", item.key(), item.label(), item.icon(), state.status)
        });
        let projects = self.library.projects.iter().map(|p| {
            format!("{} {} {} {}", p.name, p.color, p.icon, self.settings.collapsed_projects.contains(&p.id))
        });
        let nav = &self.w.nav;
        let cursor = nav.cursor.as_ref().filter(|_| nav.focused && nav.keyboard);
        let vault = (self.vault.is_some(), self.vault_exists, self.w.unlock.as_ref().map(|u| (u.creating, u.busy, &u.error)));
        let transfers = self.transfers.read(cx);
        let transfers = (transfers.attention(), transfers.is_open(), transfers.new_download());
        let update = std::mem::discriminant(&self.update);
        let rest = (cursor, nav.menu.as_ref().map(|m| &m.target), vault, transfers, update, self.activity_step);
        format!("{}\n{}\n{rest:?}", projects.collect::<Vec<_>>().join("\n"), rows.collect::<Vec<_>>().join("\n"))
    }

    /// The sidebar's rows, in order. Kept small (indices) so working it out on every frame is
    /// cheap; only the rows in view are built into elements.
    pub(super) fn sidebar_rows(&self) -> Vec<SidebarRow> {
        let shells = self.sidebar_shells();
        let ports = self.serial_items().len();
        self.sidebar_rows_for(shells.len(), ports)
    }

    fn sidebar_rows_for(&self, shells: usize, ports: usize) -> Vec<SidebarRow> {
        let mut rows = Vec::with_capacity(shells + ports + self.library.projects.len() + 2);
        for index in 0..shells {
            rows.push(SidebarRow::Shell { index });
        }
        // Only while a port is plugged in, saved or open (ADR 0021).
        if ports > 0 {
            rows.push(SidebarRow::SerialHeader);
            rows.extend((0..ports).map(|index| SidebarRow::Serial { index }));
        }
        rows.push(SidebarRow::ProjectsHeader);
        if self.library.projects.is_empty() {
            rows.push(SidebarRow::NoProjects);
            return rows;
        }
        let has_expanded_hosts = self
            .library
            .projects
            .iter()
            .any(|p| !p.hosts.is_empty() && !self.settings.collapsed_projects.contains(&p.id));
        let hosts = has_expanded_hosts.then(|| self.library.host_indices());
        for (pi, project) in self.library.projects.iter().enumerate() {
            rows.push(SidebarRow::Project { index: pi });
            if self.settings.collapsed_projects.contains(&project.id) {
                continue;
            }
            let start = rows.len();
            if let Some(hosts) = &hosts {
                for id in &project.hosts {
                    let Some(&host) = hosts.get(id.as_str()) else { continue };
                    rows.push(SidebarRow::Host { project: pi, host });
                }
            }
            for shell in 0..project.shells.len() {
                rows.push(SidebarRow::ProjectShell { project: pi, shell });
            }
            if rows.len() == start {
                rows.push(SidebarRow::FirstHost { project: pi });
            }
        }
        rows
    }

    /// One row of the sidebar list, built only when it's in view.
    fn render_sidebar_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.global::<Appearance>().app.navigation();
        let Some(row) = self.w.sidebar_rows.get(ix).cloned() else { return div().into_any_element() };
        let element = match row {
            SidebarRow::Shell { index, .. } => match self.w.sidebar_shells.get(index).cloned() {
                Some(shell) => div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(self.render_item(&SidebarItem::Shell { project: None, shell }, p.brand, 8., p, cx))
                    .into_any_element(),
                None => div().into_any_element(),
            },
            SidebarRow::ProjectsHeader => {
        div()
                .pl(px(8.))
                // The button's icon centered on the trailing column (see `TRAILING_SLOT`).
                .pr(px(TRAILING_PAD + (TRAILING_SLOT - 24.) / 2.))
                .pt(px(12.))
                .pb(px(2.))
                .flex()
                .items_center()
                .justify_between()
                .child(section_label("Projects", p))
                .child(
                    icon_button("new-project", "folder-plus", p)
                        .aria_label("New project")
                        .size(px(24.))
                        .tooltip(|window, cx| Tooltip::new("New project").build(window, cx))
                        .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.open_new_project(window, cx))),
                )
            .into_any_element()
            }
            SidebarRow::SerialHeader => div()
                .pl(px(8.))
                .pr(px(TRAILING_PAD))
                .pt(px(12.))
                .pb(px(2.))
                .h(px(38.))
                .flex()
                .items_center()
                .child(section_label("Serial", p))
                .into_any_element(),
            SidebarRow::Serial { index } => match self.w.sidebar_serial.get(index).cloned() {
                Some(port) => self.render_item(&SidebarItem::Serial(port), p.brand, 8., p, cx),
                None => div().into_any_element(),
            },
            SidebarRow::NoProjects => {
            div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(p.text_faint)
                    .child("Group your hosts into projects, each with its own color.")
                .into_any_element()
            }
            SidebarRow::Project { index } => self.render_project_row(index, p, cx),
            SidebarRow::FirstHost { project } => {
                let Some(project) = self.library.projects.get(project) else { return div().into_any_element() };
                let pid_add = project.id.clone();
                let focused = self.nav_focus_on(&NavTarget::AddHost(project.id.clone()));
                div()
                        .id(SharedString::from(format!("first-host-{}", project.id)))
                        .relative()
                        .when(focused, |el| el.child(focus_ring(p.corner(8.), p)))
                        .h(px(32.))
                        .ml(px(NESTED_INSET))
                        .pl(px(NESTED_INDENT - NESTED_INSET))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .rounded(p.corner(8.))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(p.text_faint)
                        .hover(|s| s.bg(p.hover).text_color(p.text_muted))
                        .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.open_new_host(pid_add.clone(), window, cx)))
                        .child(icon_el("plus", 14., p.text_faint))
                        .child("Add a host")
                    .into_any_element()
            }
            SidebarRow::Host { project, host, .. } => {
                let (Some(project), Some(host)) = (self.library.projects.get(project), self.library.hosts.get(host)) else {
                    return div().into_any_element();
                };
                let color = project_color(&project.color);
                let item = SidebarItem::Host { project: ProjectTag::of(project), host: Arc::new(host.clone()) };
                div().flex().flex_col().gap(px(2.))
                    .child(self.render_item(&item, color, NESTED_INDENT, p, cx)).into_any_element()
            }
            SidebarRow::ProjectShell { project, shell, .. } => {
                let Some(project) = self.library.projects.get(project) else { return div().into_any_element() };
                let Some(shell) = project.shells.get(shell) else { return div().into_any_element() };
                let color = project_color(&project.color);
                let item = SidebarItem::Shell { project: Some(ProjectTag::of(project)), shell: shell.clone() };
                div().flex().flex_col().gap(px(2.))
                    .child(self.render_item(&item, color, NESTED_INDENT, p, cx)).into_any_element()
            }
        };
        // Every row of a Project's group takes a Host dropped on it (moved to that Project);
        // the whole group lights up while one is held over it.
        let project_index = match row {
            SidebarRow::Project { index }
            | SidebarRow::FirstHost { project: index }
            | SidebarRow::Host { project: index, .. }
            | SidebarRow::ProjectShell { project: index, .. } => Some(index),
            _ => None,
        };
        let project_id = project_index.and_then(|i| self.library.projects.get(i)).map(|p| p.id.clone());
        let wrapper = div().id(("sidebar-row", ix)).mx(px(4.)).px(px(4.)).pb(px(2.)).child(element);
        let Some(project_id) = project_id else { return wrapper.into_any_element() };
        // A Project dragged to reorder lights up nothing: the line between groups shows where
        // it goes, and a lit group would look like dropping it inside.
        let lit = self.drop_project(cx) == Some(project_id.as_str());
        let first = matches!(row, SidebarRow::Project { .. });
        let last = !matches!(
            self.w.sidebar_rows.get(ix + 1),
            Some(SidebarRow::FirstHost { project } | SidebarRow::Host { project, .. } | SidebarRow::ProjectShell { project, .. })
                if Some(*project) == project_index
        );
        let blue = split::drop_color();
        let (over, dropped) = (project_id.clone(), project_id);
        let (order_over, order_drop) = (over.clone(), dropped.clone());
        // A Host dragged within its Project: a line where it would go.
        let line = self.reorder_line(ix, cx);
        wrapper
            .relative()
            .when_some(line, |el, after| {
                el.child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .right(px(6.))
                        .h(px(2.))
                        .rounded(px(1.))
                        .bg(blue)
                        // In the 2 px gap under a row (its `pb`), whether drawn for the row above
                        // or the row below, so both sides of a gap put it in the same place.
                        .map(|el| if after { el.bottom(px(0.)) } else { el.top(px(-2.)) }),
                )
            })
            .when(lit, |el| {
                el.bg(blue.opacity(if p.dark { 0.16 } else { 0.1 }))
                    .when(first, |el| el.rounded_t(p.corner(10.)))
                    .when(last, |el| el.rounded_b(p.corner(10.)))
            })
            .on_drag_move(cx.listener_in(move |this, event: &gpui::DragMoveEvent<DraggedItem>, _, cx| {
                this.drag_over_project(&over, ix, event, cx)
            }))
            .on_drop(cx.listener_in(move |this, dragged: &DraggedItem, _, cx| this.drop_on_project(&dropped, dragged, cx)))
            .on_drag_move(cx.listener_in(move |this, event: &gpui::DragMoveEvent<DraggedProject>, _, cx| {
                this.drag_project_order(&order_over, ix, event, cx)
            }))
            .on_drop(cx.listener_in(move |this, dragged: &DraggedProject, _, cx| this.drop_project_order(&order_drop, dragged, cx)))
            .into_any_element()
    }

    fn render_project_row(&self, index: usize, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.library.projects.get(index) else { return div().into_any_element() };
            let color = project_color(&project.color);
            let collapsed = self.settings.collapsed_projects.contains(&project.id);
            let sessions: Vec<&SessionEntry> = self.sessions.iter().filter(|s| match s.item() {
                ItemKey::Host { project: id, host } => id == &project.id && project.hosts.contains(host),
                ItemKey::Shell { project: id, name } => id.as_ref() == Some(&project.id) && project.shells.iter().any(|sh| &sh.name == name),
                ItemKey::Serial { .. } => false,
            }).collect();
            let live = sessions.iter().filter(|s| s.is_live()).count();
            let busy = sessions.iter().any(|s| self.sessions.busy_out_of_sight(s));
            // Folded away with the Session in use inside: the row says so.
            let holds_active = collapsed && sessions.iter().any(|s| Some(s.id()) == self.sessions.active());
            let focused = self.nav_focus_on(&NavTarget::Project(project.id.clone()));
            let pid = project.id.clone();
            let pid_host = project.id.clone();
            // A Host from another Project is held over this one's group.
            let move_here = self.drop_project(cx) == Some(project.id.as_str());
            let project_menu = self.project_menu(index, cx);
            let click_id = project.id.clone();
            div()
                    .id(SharedString::from(format!("project-{}", project.id)))
                    .group("project-row")
                    .role(gpui::Role::TreeItem)
                    .aria_label(project.name.clone())
                    .aria_level(1)
                    .aria_expanded(!collapsed)
                    .text_size(px(13.))
                    .relative()
                    .h(px(36.))
                    .pl(px(8.))
                    .pr(px(TRAILING_PAD))
                    .mt(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(p.corner(8.))
                    .cursor_pointer()
                    .tooltip(|window, cx| Tooltip::new("Drag to reorder projects").build(window, cx))
                    .on_drag(
                        DraggedProject { id: project.id.clone(), label: project.name.clone().into(), icon: project.icon.clone(), color },
                        self.project_drag_preview(cx),
                    )
                    // Not while something is dragged over it, which would look like a drop inside.
                    .when(!cx.has_active_drag(), |el| el.hover(|s| s.bg(p.hover)))
                    .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                        this.nav_clicked(NavTarget::Project(click_id.clone()), cx);
                        this.set_project_collapsed(&pid, !collapsed, cx);
                    }))
                    // Folded away with the Session in use inside: a bar in the Project's color
                    // at its edge, where hovering can't be mistaken for it.
                    .when(holds_active, |el| {
                        el.child(div().absolute().left(px(0.)).top(px(9.)).bottom(px(9.)).w(px(3.)).rounded(px(2.)).bg(color))
                    })
                    .child(badge(&project.icon, color, 22.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            // A long name ends before "Move here", which is wider than the
                            // chevron it shows over.
                            .when(move_here, |el| el.mr(px(30.)))
                            .child(project.name.clone()),
                    )
                    // When collapsed, show how many Sessions are live inside. It gives way to the
                    // row's add button while hovered or under the keyboard's cursor, so the two never sit
                    // on top of each other.
                    .when(collapsed && live > 0, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .text_size(px(11.))
                                .text_color(p.text_faint)
                                .group_hover("project-row", |s| s.invisible())
                                // "Move here" takes its place during a drag.
                                .when(move_here || focused, |el| el.invisible())
                                .when(busy, |el| {
                                    el.child(activity_icon(
                                        SharedString::from(format!("activity-project-{}", project.id)),
                                        self.activity_phase(),
                                        p,
                                    ))
                                })
                                .child(format!("{live} live")),
                        )
                    })
                    .child(
                        // Like a host row's buttons: the hover color over the sidebar's, so its
                        // backdrop matches the hovered row.
                        div()
                            .absolute()
                            .right(px(TRAILING_PAD + TRAILING_SLOT + 4.))
                            .top(px(6.))
                            .rounded(p.corner(7.))
                            .bg(p.sidebar)
                            .when(!focused, |el| el.invisible().group_hover("project-row", |s| s.visible()))
                            .child(
                                div().rounded(p.corner(7.)).bg(p.hover).child(
                                    row_action_button(SharedString::from(format!("add-host-{}", project.id)), "plus", p)
                                        .aria_label("Add host")
                                        .size(px(24.))
                                        .tooltip(|window, cx| Tooltip::new("Add host").build(window, cx))
                                        .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.open_new_host(pid_host.clone(), window, cx);
                                        })),
                                ),
                            ),
                    )
                    // The chevron keeps its slot during a drag, so the name doesn't move when
                    // "Move here" shows over the row's right end instead.
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(TRAILING_SLOT))
                            .flex()
                            .justify_center()
                            .when(move_here, |el| el.invisible())
                            .child(icon_el(if collapsed { "chevron-right" } else { "chevron-down" }, 14., p.text_faint)),
                    )
                    .when(move_here, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right(px(TRAILING_PAD))
                                .flex()
                                .items_center()
                                .text_size(px(11.5))
                                .font_weight(crate::theme::MEDIUM)
                                .text_color(split::drop_color())
                                .child("Move here"),
                        )
                    })
                    .children(self.row_menu_anchor(NavTarget::Project(project.id.clone()), cx))
                    .when(focused, |el| el.child(focus_ring(p.corner(8.), p)))
                    .context_menu(project_menu)
                .into_any_element()
    }

    /// A Project row's menu.
    pub(super) fn project_menu(&self, index: usize, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static {
        let ws = cx.entity().downgrade();
        let id = self.library.projects.get(index).map(|p| p.id.clone()).unwrap_or_default();
        let collapsed = self.settings.collapsed_projects.contains(&id);
        move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let (a, b, c, d, e) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
            menu.item(menu_item("Add host…", Some("plus"), &ws, move |this, window, cx| this.open_new_host(a.clone(), window, cx)))
                .item(menu_item("Edit project…", None, &ws, move |this, window, cx| this.open_edit_project(b.clone(), window, cx)))
                .item(menu_item("Share project…", None, &ws, move |this, window, cx| this.share_project(&e, window, cx)))
                .item(menu_item(if collapsed { "Expand" } else { "Collapse" }, None, &ws, move |this, _, cx| {
                    this.set_project_collapsed(&c, !collapsed, cx);
                }))
                .separator()
                .item(menu_item("Delete project…", Some("trash"), &ws, move |this, _, cx| this.confirm_delete_project(d.clone(), cx)))
        }
    }

    pub(super) fn render_sidebar(&mut self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = p.navigation();
        // Keep the primary labels readable near the 200px minimum; secondary hints return
        // once there is room for them. Use the clamped width, including in small windows.
        let width = self.sidebar_width(window);
        let compact = width < 240.;
        self.w.sidebar_compact = compact;
        self.w.sidebar_width_px = width;
        // Only the rows in view are built (hundreds of hosts would otherwise cost milliseconds
        // on every frame). Row heights are measured once and kept until the rows change.
        let (shells, serial, rows) = crate::perf::time("sidebar rows", || {
            let shells = self.sidebar_shells();
            let serial: Vec<Arc<serial_ports::SerialItem>> = self.serial_items().into_iter().map(Arc::new).collect();
            let rows = self.sidebar_rows_for(shells.len(), serial.len());
            (shells, serial, rows)
        });
        self.w.sidebar_shells = shells;
        self.w.sidebar_serial = serial;
        if rows != self.w.sidebar_rows {
            // Replace only the rows that changed. A reset would scroll the list to the top
            // whenever a Session opens or closes.
            let (old, new) = changed_rows(&self.w.sidebar_rows, &rows);
            self.w.sidebar_list.splice(old, new);
            self.w.sidebar_rows = rows;
        }
        // Keyboard use (see `nav.rs`): the cursor shows while the keyboard is in the list.
        self.w.nav.focused = self.w.nav.focus.is_focused(window);
        if self.w.nav.focused && self.w.nav.cursor.is_none() {
            self.w.nav.cursor = self.nav_targets(&self.w.sidebar_rows).first().map(|(t, _)| t.clone());
        }
        if let Some(ix) = self.take_nav_reveal() {
            self.w.sidebar_list.scroll_to_reveal_item(ix);
        }
        #[cfg(test)]
        {
            self.w.sidebar_drawn = Some(self.sidebar_state(cx));
        }
        let list = div()
            .id("sidebar-list")
            .key_context(nav::CONTEXT)
            .track_focus(&self.w.nav.focus)
            .role(gpui::Role::Tree)
            .aria_label("Hosts and sessions")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_action(cx.listener_in(|this, _: &nav::NavUp, window, cx| if this.nav_owns(window, cx) { this.nav_step(-1, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavDown, window, cx| if this.nav_owns(window, cx) { this.nav_step(1, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavFirst, window, cx| if this.nav_owns(window, cx) { this.nav_step(isize::MIN, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavLast, window, cx| if this.nav_owns(window, cx) { this.nav_step(isize::MAX, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavExpand, window, cx| if this.nav_owns(window, cx) { this.nav_expand(cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavCollapse, window, cx| if this.nav_owns(window, cx) { this.nav_collapse(cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavOpen, window, cx| if this.nav_owns(window, cx) { this.nav_open(false, window, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavOpenAnother, window, cx| if this.nav_owns(window, cx) { this.nav_open(true, window, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavEdit, window, cx| if this.nav_owns(window, cx) { this.nav_edit(window, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavEditHost, window, cx| if this.nav_owns(window, cx) { this.nav_edit(window, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavDelete, window, cx| if this.nav_owns(window, cx) { this.nav_delete(false, window, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavDeleteHost, window, cx| if this.nav_owns(window, cx) { this.nav_delete(true, window, cx) }))
            .on_action(cx.listener_in(|this, _: &nav::NavMenu, window, cx| if this.nav_owns(window, cx) { this.nav_menu(window, cx) }))
            // A click focuses the list too; the cursor shows again once a key is used.
            .on_mouse_down(MouseButton::Left, cx.listener_in(|this, _: &gpui::MouseDownEvent, _, cx| this.set_nav_keyboard(false, cx)))
            .on_action(cx.listener_in(|this, _: &nav::NavLeave, window, cx| if this.nav_owns(window, cx) { this.nav_leave(window, cx) }))
            .child(
                list(self.w.sidebar_list.clone(), cx.processor(|this, ix, _window, cx| this.render_sidebar_row(ix, cx)))
                    .flex_1()
                    .min_h_0(),
            );

        let (attention, downloads_open, new_download, activity) = {
            let t = self.transfers.read(cx);
            (t.attention(), t.is_open(), t.new_download(), t.activity())
        };
        let ring_fraction = match activity {
            Activity::Idle => None,
            Activity::Unknown => Some(None),
            Activity::Progress(f) => Some(Some(f)),
        };
        let footer_row = |id: &'static str, icon: &str, label: String| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .tab_index(0)
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .h(px(32.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(p.corner(8.))
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(p.text_muted)
                .hover(|s| s.bg(p.hover).text_color(p.hover_text))
                .child(icon_el(icon, 15., p.text_faint))
                .child(label)
        };

        let nav = island(p)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(10.))
                    .flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("quick-connect")
                            .flex_1()
                            .min_w_0()
                            .role(gpui::Role::Button)
                            .aria_label("Quick connect")
                            .tab_index(0)
                            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                            .h(px(34.))
                            .pl(px(10.))
                            .pr(px(7.))
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded(p.corner(8.))
                            .bg(p.hover)
                            .border_1()
                            .border_color(p.border)
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(p.hover_text)
                            .hover(|s| s.bg(p.active))
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.open_picker(window, cx)))
                            .child(icon_el("search", 14., p.hover_text))
                            .child(div().flex_1().min_w_0().truncate().child("Quick connect"))
                            .when(!compact, |el| el.child(kbd("Ctrl Shift K", p.highlighted()))),
                    )
                    .child(self.render_sidebar_hide_button(p, cx)),
            )
            .child(list.pb(px(8.)));

        div()
            .w(px(width))
            .h_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(ISLAND_GAP))
            .child(nav)
            .child(
                island(p)
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(self.render_vault_row(compact, p, cx).map(|row| div().pb(px(6.)).child(row)))
                    // Always available; the number is what needs a look.
                    .child(
                        footer_row("downloads", "arrow-down-up", "Transfers".into())
                            .aria_expanded(downloads_open)
                            .when_some(ring_fraction, |el, fraction| {
                                // Around the 15px icon (8px in, centered in the 32px row):
                                // the combined progress of everything running.
                                let label = match fraction {
                                    Some(f) => format!("Transfers, {}% done", (f * 100.).round()),
                                    None => "Transfers, in progress".to_string(),
                                };
                                el.aria_label(label).child(
                                    div().absolute().left(px(8. + 7.5 - 12.)).top(px(16. - 12.)).child(progress_ring(
                                        "downloads-ring",
                                        fraction,
                                        24.,
                                        2.,
                                        p.border,
                                        p.brand,
                                    )),
                                )
                            })
                            // The new-download dot waits until nothing is running.
                            .when(new_download && ring_fraction.is_none(), |el| {
                                el.aria_label("Transfers, new download").child(
                                    // A dot on the icon's top-right corner (the 15px icon
                                    // sits 8px in, 8.5px down), ringed in the sidebar's
                                    // color so it reads as cut out of the icon.
                                    div()
                                        .absolute()
                                        .left(px(17.))
                                        .top(px(5.5))
                                        .size(px(10.))
                                        .rounded_full()
                                        .bg(p.brand)
                                        .border_2()
                                        .border_color(p.sidebar),
                                )
                            })
                            .relative()
                            .when(downloads_open, |el| el.bg(p.active).text_color(p.active_text))
                            .child(div().flex_1())
                            .when(attention > 0, |el| {
                                el.child(
                                    div()
                                        .min_w(px(18.))
                                        .h(px(18.))
                                        .px(px(5.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(p.corner(6.))
                                        .bg(p.brand_soft)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.brand)
                                        .child(attention.to_string()),
                                )
                            })
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                                this.transfers.update(cx, |t, cx| t.toggle(window, cx));
                            })),
                    )
                    .child(
                        div().flex().items_center().gap(px(4.))
                            .child(
                                footer_row("settings", "settings", "Settings".into())
                                    .flex_1().min_w_0()
                                    .child(div().flex_1())
                                    // As Quick connect's: left out where the sidebar is narrow.
                                    .when(!compact, |el| el.child(kbd("Ctrl ,", p)))
                                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                                        this.open_settings(SettingsSection::General, window, cx)
                                    })),
                            )
                            .children(self.render_update_button(p, cx)),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::keyboard_tests::{Probe, ssh};
    use super::*;
    use crate::ui::terminal_view::headless;

    #[test]
    fn output_replays_the_sidebar_and_changes_draw_it_again() {
        Probe::run(|probe, cx| {
            let view = probe.session(ssh(), cx);
            probe.draw(cx);
            assert!(!probe.builds_sidebar_for(&view, cx), "a frame for the terminal alone");
            // `Probe::draw` compares what the sidebar was drawn from after each of these.
            let drawn = |change: &str, cx: &mut App| {
                let drawn = probe.with(cx, |this, _, _| this.w.sidebar_drawn.take());
                assert!(drawn.is_some(), "{change} draws the sidebar again");
            };
            for status in [Status::Connected, Status::Disconnected("no route".into()), Status::Connecting, Status::Connected] {
                view.update(cx, |view, cx| view.set_status(status.clone(), cx));
                probe.draw(cx);
                drawn(&format!("{status:?}"), cx);
            }
            probe.with(cx, |this, _, cx| {
                let mut library = this.library.clone();
                library.hosts[0].name = "renamed".into();
                this.commit_library(library).unwrap();
                cx.notify();
            });
            drawn("a new name", cx);
            for collapsed in [true, false] {
                probe.with(cx, |this, _, cx| this.set_project_collapsed("lab", collapsed, cx));
                drawn("folding a Project", cx);
            }
            probe.with(cx, |this, window, cx| this.show_unlock("", window, cx));
            drawn("the master password popover", cx);
            probe.with(cx, |this, window, cx| this.skip_unlock(window, cx));
            drawn("closing it", cx);
            probe.with(cx, |this, window, cx| this.remove_session(this.sessions.active().unwrap(), window, cx));
            drawn("closing a Session", cx);
        });
    }

    #[test]
    fn a_replayed_sidebar_still_takes_keys_and_clicks() {
        Probe::run(|probe, cx| {
            let view = probe.session(ssh(), cx);
            let replay = |cx: &mut App| (0..3).for_each(|_| assert!(!probe.builds_sidebar_for(&view, cx)));
            let folded = |cx: &mut App| probe.with(cx, |this, _, _| this.settings.collapsed_projects.contains("lab"));
            probe.press("ctrl-shift-h", cx);
            // The cursor starts on the shown Session's Host: out to its Project, then fold it.
            for _ in 0..2 {
                replay(cx);
                probe.press("left", cx);
            }
            assert!(folded(cx), "the arrow keys reach it");
            // A click hides the keyboard's cursor, even one on nothing.
            replay(cx);
            let cursor = |cx: &mut App| probe.with(cx, |this, _, _| this.w.nav.focused && this.w.nav.keyboard);
            assert!(cursor(cx));
            headless::click(probe.window, gpui::point(px(90.), px(400.)), cx);
            probe.draw(cx);
            assert!(!cursor(cx));
            let y = (60..400).step_by(6).find(|y| {
                headless::click(probe.window, gpui::point(px(90.), px(*y as f32)), cx);
                probe.draw(cx);
                replay(cx);
                !folded(cx)
            });
            assert!(y.is_some(), "a click on the Project's row unfolds it");
        });
    }

    #[test]
    fn a_narrower_window_or_sidebar_fits_the_sidebar_again() {
        Probe::run(|probe, cx| {
            let view = probe.session(ssh(), cx);
            assert!(!probe.builds_sidebar_for(&view, cx));
            // Without a notify: the view's own size says so.
            probe.with(cx, |this, _, _| this.settings.sidebar_width = 210.);
            probe.with(cx, |this, _, _| assert!(this.w.sidebar_compact && this.w.sidebar_width_px == 210.));
        });
    }

    #[test]
    fn a_session_out_of_sight_redraws_the_window_only_for_what_shows() {
        Probe::run(|probe, cx| {
            let hidden = probe.session(ssh(), cx);
            hidden.update(cx, |view, cx| view.set_status(Status::Connected, cx));
            let shell = SessionKind::Local { shell: LocalShell::default() };
            let shown = probe.with(cx, |this, window, cx| {
                this.add_session(ItemKey::Shell { project: None, name: "bash".into() }, shell, "bash", window, cx)
            });
            let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
            let seen = redraws.clone();
            let ws = probe.with(cx, |_, _, cx| cx.entity());
            cx.observe(&ws, move |_, _| seen.set(seen.get() + 1)).detach();
            let news = |view: &Entity<TerminalView>, change: fn(&mut TerminalView), cx: &mut App| {
                redraws.set(0);
                view.update(cx, |view, cx| {
                    change(view);
                    cx.emit(TerminalEvent::Changed);
                });
                probe.draw(cx);
                redraws.get() > 0
            };
            assert!(!news(&hidden, |_| {}, cx), "nothing new, as after a latency reply");
            assert!(!news(&hidden, |view| view.title = "vim".into(), cx), "no tab shows this title");
            assert!(news(&hidden, |view| view.busy = true, cx), "its row shows that it prints");
            assert!(news(&hidden, |view| view.busy = false, cx), "and that it stopped");
            assert!(news(&shown, |view| view.title = "make".into(), cx), "its tab's tooltip names it");
            assert!(!news(&shown, |view| view.busy = true, cx), "printing in sight shows nowhere else");
            assert!(news(&hidden, |view| view.status = Status::Disconnected("gone".into()), cx));
            // The title kept meanwhile is there once its tab shows.
            let title = probe.with(cx, |this, _, _| this.sessions.iter().next().unwrap().ui.title.clone());
            assert_eq!(title.as_ref(), "vim");
        });
    }
}
