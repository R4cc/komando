//! Split view and dragging sidebar items.
//!
//! A Host or Local Shell dragged from the sidebar onto the terminal area shows a blue
//! rectangle over the half it would take, following the pointer; let go and it opens there,
//! beside the Session you were in. Dragged onto another Project's group in the sidebar, a
//! Host moves to that Project; dragged up or down within its own Project, it changes place
//! there, a blue line showing where it would go.
//!
//! The divider between the two panes of a split is dragged to give one more room than the
//! other; a double-click on it goes back to halves.
//!
//! What a drop puts where, and how a split behaves as Sessions come and go, is decided in
//! `sessions.rs`; this file draws it and carries it out.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Context, DragMoveEvent, Hsla, Pixels, Point, SharedString, Window,
    div, ease_out_quint, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use super::sessions::{Placed, Side};
use super::{ItemKey, Pending, SidebarItem, SidebarRow, Workspace};
use crate::theme::{AppPalette, Appearance, project_color};
use crate::ui::widgets::{ISLAND_GAP, ISLAND_RADIUS, icon_el};
use super::windows::EnterWindow as _;

/// What is dragged: a sidebar item, or one of its Sessions (a tab in the title bar).
#[derive(Clone)]
pub(super) struct DraggedItem {
    pub key: ItemKey,
    pub session: Option<usize>,
    pub label: SharedString,
    pub icon: String,
    pub color: Hsla,
}

/// Separate from Hosts/Sessions so moving a Project cannot open or move its connections.
#[derive(Clone)]
pub(super) struct DraggedProject {
    pub id: String,
    pub label: SharedString,
    pub icon: String,
    pub color: Hsla,
}

/// Where the dragged item would land if it were let go now.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum DropTarget {
    ProjectOrder { id: String, index: usize, row: usize, hover_row: usize, after: bool },
    /// A half of the terminal area: it opens there, beside the Session that is shown.
    Pane(Side),
    /// The whole terminal area, when no Session is shown: it just opens.
    Main,
    /// A Project's group in the sidebar: the Host moves there. `row` is the sidebar row under
    /// the pointer (each row of the group is a target of its own).
    Project { id: String, row: usize },
    /// Between two Hosts of the dragged Host's own Project: it moves there. `index` is its
    /// new place among the Project's Hosts (see `Library::reorder_host`); the line is drawn
    /// along the top of sidebar row `row`, or along its bottom when `after`.
    Reorder { project: String, index: usize, row: usize, after: bool },
}

/// What is dragged while moving the divider of a split (drawn as nothing).
pub(super) struct SplitDivider;

impl Render for SplitDivider {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The narrowest a pane of a split is dragged, in pixels, while the window has room for it.
const MIN_PANE_WIDTH: f32 = 240.;

/// The color of every drop indicator: blue whatever the Theme's accent.
pub(super) fn drop_color() -> Hsla {
    project_color("blue")
}

impl Workspace {
    pub(super) fn project_drag_preview(
        &self,
        cx: &Context<Self>,
    ) -> impl Fn(&DraggedProject, Point<Pixels>, &mut Window, &mut gpui::App) -> gpui::Entity<DragPreview> + 'static {
        let ws = cx.entity().downgrade();
        move |dragged, offset, _, cx| {
            let _ = ws.update(cx, |this, cx| this.set_drop_target(None, cx));
            let ws = ws.clone();
            cx.new(|cx| {
                cx.on_release(move |_, cx| cx.defer(move |cx| {
                    let _ = ws.update(cx, |this, cx| this.clear_drop_targets(cx));
                })).detach();
                DragPreview { native: false, label: dragged.label.clone(), icon: dragged.icon.clone(), color: dragged.color, offset }
            })
        }
    }

    pub(super) fn drag_project_order(&mut self, project: &str, row: usize, event: &DragMoveEvent<DraggedProject>, cx: &mut Context<Self>) {
        let dragged = event.drag(cx).id.clone();
        let target = if event.bounds.contains(&event.event.position) && !self.modal_open(cx) {
            let from = self.library.projects.iter().position(|p| p.id == dragged);
            let to = self.library.projects.iter().position(|p| p.id == project);
            match (from, to) {
                (Some(from), Some(to)) => {
                    let after = !matches!(self.w.sidebar_rows.get(row), Some(SidebarRow::Project { .. }))
                        || event.event.position.y > event.bounds.center().y;
                    let index = to + usize::from(after);
                    let boundary = if after {
                        self.w.sidebar_rows.iter().rposition(|r| match r {
                            SidebarRow::Project { index } => *index == to,
                            SidebarRow::FirstHost { project } | SidebarRow::Host { project, .. }
                            | SidebarRow::ProjectShell { project, .. } => *project == to,
                            _ => false,
                        })
                    } else {
                        self.w.sidebar_rows.iter().position(|r| matches!(r, SidebarRow::Project { index } if *index == to))
                    };
                    boundary.filter(|_| index != from && index != from + 1)
                        .map(|boundary| DropTarget::ProjectOrder { id: project.to_owned(), index, row: boundary, hover_row: row, after })
                }
                _ => None,
            }
        } else {
            None
        };
        // Each row receives movement events; leaving an unrelated row must not erase the
        // target selected by the row currently under the pointer.
        let here = matches!(&self.w.drop_target, Some(DropTarget::ProjectOrder { hover_row, .. }) if *hover_row == row);
        if target.is_some() || (here && !event.bounds.contains(&event.event.position)) {
            self.set_drop_target(target, cx);
        } else if event.bounds.contains(&event.event.position) {
            self.set_drop_target(None, cx);
        }
    }

    pub(super) fn drop_project_order(&mut self, project: &str, dragged: &DraggedProject, cx: &mut Context<Self>) {
        let target = self.w.drop_target.take();
        cx.notify();
        if self.modal_open(cx) {
            return;
        }
        if let Some(DropTarget::ProjectOrder { id, index, .. }) = target && id == project {
            let mut library = self.library.clone();
            if library.reorder_project(&dragged.id, index)
                && let Err(err) = self.commit_library(library) {
                    self.show_toast(format!("Couldn't reorder projects: {err:#}"), cx);
                }
        }
    }

    /// The payload for dragging a sidebar row.
    pub(super) fn dragged(&self, item: &SidebarItem, session: Option<usize>, color: Hsla) -> DraggedItem {
        let label = match session.and_then(|id| self.sessions.get(id)) {
            Some(s) => s.label().clone(),
            None => item.label().to_string().into(),
        };
        DraggedItem { key: item.key(), session, label, icon: item.icon(), color }
    }

    /// Builds the chip that follows the pointer when a sidebar row is dragged. A drag let go
    /// outside the window reaches no drop handler, so a new drag starts from no target.
    pub(super) fn drag_preview(
        &self,
        cx: &Context<Self>,
    ) -> impl Fn(&DraggedItem, Point<Pixels>, &mut Window, &mut gpui::App) -> gpui::Entity<DragPreview> + 'static {
        let ws = cx.entity().downgrade();
        move |dragged, offset, window, cx| {
            let native = ws.update(cx, |this, cx| {
                this.enter(window, cx);
                this.w.drop_target = None;
                // Any Session can be carried out to another window: where the platform can,
                // its chip follows the pointer outside this one.
                let session = dragged.session.or_else(|| this.sessions.item_session(&dragged.key));
                this.w.native_drag = session
                    .and_then(|_| crate::platform::DragPreview::new(&dragged.label, window, cx.global::<Appearance>().app.dark));
                this.w.native_drag.is_some()
            }).unwrap_or(false);
            let ws = ws.clone();
            cx.new(|cx| {
                cx.on_release(move |_, cx| cx.defer(move |cx| {
                    let _ = ws.update(cx, |this, _| {
                        for state in this.states_mut() {
                            state.native_drag = None;
                        }
                    });
                })).detach();
                let mut preview = DragPreview::new(dragged, offset);
                preview.native = native;
                preview
            })
        }
    }

    /// Show `key` (or its `session`) on `side` of the terminal area, beside what is shown.
    pub(super) fn open_in_split(
        &mut self,
        key: &ItemKey,
        session: Option<usize>,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(placed) = self.sessions.place(key, session, side) else { return };
        match placed {
            Placed::Show(id) => self.activate(id, window, cx),
            Placed::Existing(id) => self.show_session(id, window, cx),
            Placed::New(pending) => {
                let Some(item) = self.item_for_key(key) else { return };
                self.sessions.wait_for_split(pending);
                self.activate_item(item, true, window, cx);
            }
        }
        cx.notify();
    }

    /// Back to one Session: the active one fills the terminal area again.
    pub(super) fn close_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions.close_split();
        self.sync_split_views(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// The gap between the two panes of a split, which is also the handle that resizes them.
    /// On a dark canvas the bare gap is a black groove between two near-black terminals and
    /// barely shows, so a hairline runs down its middle. It is pure white (black in light
    /// themes) at low alpha, so it takes no tint from the canvas, and it stops where the
    /// islands' corners start to curve, so it spans only their straight edges. Hovered or
    /// dragged, it takes the accent color, as the sidebar's divider does.
    pub(super) fn render_split_divider(&self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // Beside the islands only, below the panes' rows of tabs when they have rows of their own.
        let rows = if self.split_rows_in_title(window) { 0. } else { super::main_area::PANE_TABS_HEIGHT };
        // Two pixels at half the ink of one: an 8 px gap has no middle pixel, so a 1 px line sits
        // a pixel nearer one island than the other. Two keep it centered, and the same width
        // hovered and dragged, so lighting it up moves nothing.
        let ink = if p.dark { gpui::white().opacity(0.14) } else { gpui::black().opacity(0.07) };
        let workspace = cx.entity().downgrade();
        div()
            .id("split-divider")
            .group("split-divider")
            .w(px(ISLAND_GAP))
            .h_full()
            .flex_shrink_0()
            .flex()
            .justify_center()
            .pt(px(rows + ISLAND_RADIUS))
            .pb(px(ISLAND_RADIUS))
            .cursor_col_resize()
            .tooltip(|window, cx| Tooltip::new("Drag to resize, double-click for halves").build(window, cx))
            .on_drag(SplitDivider, move |_, _, _, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.w.split_resizing = true;
                    this.w.drop_target = None;
                    cx.notify();
                });
                let workspace = workspace.clone();
                cx.new(|cx| {
                    // Release covers cancellation and letting go outside the window too.
                    cx.on_release(move |_, cx| {
                        // Every window's: this runs with no window, and a drag is in one only.
                        let _ = workspace.update(cx, |this, cx| {
                            for state in this.states_mut() {
                                state.split_resizing = false;
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    SplitDivider
                })
            })
            .on_click(cx.listener_in(|this, event: &ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.sessions.set_split_ratio(0.5);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .rounded_full()
                    .bg(ink)
                    .when(self.w.split_resizing, |el| el.bg(p.brand))
                    .group_hover("split-divider", |s| s.bg(p.brand.opacity(0.6))),
            )
            .into_any_element()
    }

    /// The divider of a split is dragged: the left pane ends where the pointer is, each pane
    /// keeping `MIN_PANE_WIDTH` while there is room. `event.bounds` is the terminal area.
    pub(super) fn drag_split_divider(&mut self, event: &DragMoveEvent<SplitDivider>, cx: &mut Context<Self>) {
        if !self.w.split_resizing {
            return;
        }
        let room = f32::from(event.bounds.size.width) - ISLAND_GAP;
        if room <= 0. {
            return;
        }
        let x = f32::from(event.event.position.x - event.bounds.left()) - ISLAND_GAP / 2.;
        let min = (MIN_PANE_WIDTH / room).min(0.5);
        let ratio = (x / room).clamp(min, 1. - min);
        let before = self.sessions.split_ratio();
        self.sessions.set_split_ratio(ratio);
        if (self.sessions.split_ratio() - before).abs() * room >= 1. {
            cx.notify();
        }
    }

    /// A drag ended, run with no window: no window shows where it would land any more.
    fn clear_drop_targets(&mut self, cx: &mut Context<Self>) {
        for state in self.states_mut() {
            state.drop_target = None;
        }
        cx.notify();
    }

    fn set_drop_target(&mut self, target: Option<DropTarget>, cx: &mut Context<Self>) {
        if self.w.drop_target != target {
            self.w.drop_target = target;
            cx.notify();
        }
    }

    /// The pointer moved while dragging: over the terminal area, the half it is over.
    pub(super) fn drag_over_main(&mut self, event: &DragMoveEvent<DraggedItem>, cx: &mut Context<Self>) {
        let position = event.event.position;
        if !event.bounds.contains(&position) {
            if matches!(self.w.drop_target, Some(DropTarget::Pane(_) | DropTarget::Main)) {
                self.set_drop_target(None, cx);
            }
            return;
        }
        let dragged = event.drag(cx).clone();
        let target = if self.modal_open(cx) {
            None
        } else if self.sessions.active().is_none() {
            Some(DropTarget::Main)
        } else {
            // A shown split's panes are where its divider puts them; otherwise halves.
            let ratio = self.drop_ratio();
            let divider = event.bounds.left() + event.bounds.size.width * ratio;
            let side = if position.x < divider { Side::Left } else { Side::Right };
            self.sessions.can_place(&dragged.key, dragged.session, side).then_some(DropTarget::Pane(side))
        };
        self.set_drop_target(target, cx);
    }

    pub(super) fn drop_on_main(&mut self, dragged: &DraggedItem, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.w.drop_target.take();
        cx.notify();
        if self.modal_open(cx) {
            return;
        }
        match target {
            Some(DropTarget::Pane(side)) => self.open_in_split(&dragged.key, dragged.session, side, window, cx),
            Some(DropTarget::Main) => match dragged.session {
                Some(id) => self.activate(id, window, cx),
                None => {
                    if let Some(item) = self.item_for_key(&dragged.key) {
                        self.activate_item(item, false, window, cx);
                    }
                }
            },
            _ => {}
        }
    }

    /// The pointer moved while dragging: over one of a Project's sidebar rows.
    pub(super) fn drag_over_project(
        &mut self,
        project: &str,
        row: usize,
        event: &DragMoveEvent<DraggedItem>,
        cx: &mut Context<Self>,
    ) {
        let over = event.bounds.contains(&event.event.position) && !self.modal_open(cx);
        let dragged = event.drag(cx);
        let (key, session) = (dragged.key.clone(), dragged.session);
        let ItemKey::Host { project: from, host } = &key else { return };
        if from == project {
            // Within its own Project: the place it would take, above or below this row.
            let after = event.event.position.y > event.bounds.center().y;
            let target = if over && session.is_none() { self.reorder_target(project, host, row, after) } else { None };
            let here = matches!(&self.w.drop_target, Some(DropTarget::Reorder { row: r, .. }) if *r == row);
            if target.is_some() || here {
                self.set_drop_target(target, cx);
            }
            return;
        }
        // A Session's tab only opens beside another; moving it would take its whole Host,
        // with every other Session of it, into the other Project.
        if session.is_some() {
            if matches!(&self.w.drop_target, Some(DropTarget::Project { .. })) {
                self.set_drop_target(None, cx);
            }
            return;
        }
        let target = DropTarget::Project { id: project.to_string(), row };
        if over {
            self.set_drop_target(Some(target), cx);
        } else if self.w.drop_target.as_ref() == Some(&target) {
            self.set_drop_target(None, cx);
        }
    }

    /// Where `host` would go in its `project` if let go over sidebar row `row` (in its top
    /// half, or its bottom half when `after`), or `None` when it would stay where it is.
    fn reorder_target(&self, project: &str, host: &str, row: usize, after: bool) -> Option<DropTarget> {
        let hosts = &self.library.projects.iter().find(|p| p.id == project)?.hosts;
        let from = hosts.iter().position(|h| h == host)?;
        let (index, row, after) = match self.w.sidebar_rows.get(row)? {
            // The Project's own row: to the top.
            SidebarRow::Project { .. } => (0, row, true),
            SidebarRow::Host { host: at, .. } => {
                let id = &self.library.hosts.get(*at)?.id;
                let place = hosts.iter().position(|h| h == id)?;
                (place + usize::from(after), row, after)
            }
            // The Project's shells, listed after its Hosts: to the bottom, under the last Host.
            SidebarRow::ProjectShell { .. } => {
                let last = (0..row).rev().find(|&r| matches!(self.w.sidebar_rows[r], SidebarRow::Host { .. }))?;
                (hosts.len(), last, true)
            }
            _ => return None,
        };
        (index != from && index != from + 1).then(|| DropTarget::Reorder { project: project.to_string(), index, row, after })
    }

    /// The line showing where a Host dragged within its Project would go, when it is drawn
    /// along sidebar row `row`: `Some(true)` along its bottom, `Some(false)` along its top.
    pub(super) fn reorder_line(&self, row: usize, cx: &gpui::App) -> Option<bool> {
        match &self.w.drop_target {
            Some(DropTarget::ProjectOrder { row: r, after, .. } | DropTarget::Reorder { row: r, after, .. })
                if *r == row && cx.has_active_drag() =>
            {
                Some(*after)
            }
            _ => None,
        }
    }

    pub(super) fn drop_on_project(&mut self, project: &str, dragged: &DraggedItem, cx: &mut Context<Self>) {
        let target = self.w.drop_target.take();
        cx.notify();
        let ItemKey::Host { project: from, host } = &dragged.key else { return };
        match target {
            Some(DropTarget::Project { id, .. }) if id == project && dragged.session.is_none() => {
                self.move_host_to(host, from, project, cx)
            }
            Some(DropTarget::Reorder { project: id, index, .. }) if id == project && from == project => {
                self.reorder_host(project, host, index, cx)
            }
            _ => {}
        }
    }

    /// Move a Host to another place within its Project.
    fn reorder_host(&mut self, project: &str, host_id: &str, index: usize, cx: &mut Context<Self>) {
        let mut library = self.library.clone();
        if !library.reorder_host(project, host_id, index) {
            return;
        }
        if let Err(err) = self.commit_library(library) {
            let name = self.library.host(host_id).map(|h| h.name.clone()).unwrap_or_default();
            self.show_toast(format!("Couldn't move {name}: {err:#}"), cx);
        }
    }

    /// The Project whose sidebar group the dragged Host would move into.
    pub(super) fn drop_project(&self, cx: &gpui::App) -> Option<&str> {
        match &self.w.drop_target {
            Some(DropTarget::Project { id, .. }) if cx.has_active_drag() => Some(id),
            _ => None,
        }
    }

    /// Move a Host to another Project. Its open Sessions go with it: they stay connected,
    /// and reconnect with the new Project's defaults.
    fn move_host_to(&mut self, host_id: &str, from: &str, to: &str, cx: &mut Context<Self>) {
        let name = self.library.host(host_id).map(|h| h.name.clone()).unwrap_or_default();
        // Its own forwards open beside the Project's: two on one port would clash.
        if let Some((theirs, own)) = self.library.forward_clash(host_id, to) {
            let project = self.library.project(to).map(|p| p.name.clone()).unwrap_or_default();
            let place = if own.kind.listens_here() { "on this computer" } else { "on the host" };
            let message = format!(
                "Couldn't move {name}: its port forward \"{}\" listens on port {} {place}, as {project}'s \"{}\" does. \
                 Pick another port, or have {name} leave out its project's forwards.",
                own.label(),
                own.port,
                theirs.label()
            );
            self.show_toast(message, cx);
            return;
        }
        let mut library = self.library.clone();
        if !library.move_host(host_id, from, to) {
            return;
        }
        if let Err(err) = self.commit_library(library) {
            self.show_toast(format!("Couldn't move {name}: {err:#}"), cx);
            return;
        }
        let old = ItemKey::Host { project: from.to_string(), host: host_id.to_string() };
        let new = ItemKey::Host { project: to.to_string(), host: host_id.to_string() };
        self.sessions.move_item(&old, &new, &name, None);
        // What opens once the Vault is unlocked opens there too, not in a Project without it.
        for (_, job) in &mut self.pending {
            if let Pending::Open { project_id, host_id: waiting, .. } = job
                && project_id == from
                && waiting == host_id
            {
                *project_id = to.to_string();
            }
        }
        self.move_on_launch(&old, &new, cx);
        // Open the Project it went to, so it can be seen there.
        self.set_project_collapsed(to, false, cx);
        let project = self.library.project(to).map(|p| p.name.clone()).unwrap_or_default();
        self.show_toast(format!("Moved {name} to {project}."), cx);
    }

    /// Where the divider stands for a drop: that of the split shown, or halves for a new one.
    fn drop_ratio(&self) -> f32 {
        if self.sessions.shown_split().is_some() { self.sessions.split_ratio() } else { 0.5 }
    }

    /// The blue rectangle over the half of the terminal area the dragged item would take.
    pub(super) fn render_drop_overlay(&self, cx: &gpui::App) -> Option<AnyElement> {
        if !cx.has_active_drag() {
            return None;
        }
        let side = match self.w.drop_target.as_ref()? {
            DropTarget::Pane(side) => Some(*side),
            DropTarget::Main => None,
            DropTarget::Project { .. } | DropTarget::Reorder { .. } | DropTarget::ProjectOrder { .. } => return None,
        };
        let p = cx.global::<Appearance>().app;
        let blue = drop_color();
        let ratio = self.drop_ratio();
        // Each part grows by its share, as the panes of a split do (see `render_pane`).
        let part = |share: f32| {
            let mut el = div().flex_1().min_w_0().h_full();
            el.style().flex_grow = Some(share);
            el
        };
        let rect = |share: f32| {
            part(share).p(px(6.)).child(
                div()
                    .size_full()
                    .rounded(p.corner(ISLAND_RADIUS - 4.))
                    .border_2()
                    .border_color(blue.opacity(0.85))
                    .bg(blue.opacity(if p.dark { 0.12 } else { 0.09 })),
            )
        };
        let id = match side {
            None => "drop-main",
            Some(Side::Left) => "drop-left",
            Some(Side::Right) => "drop-right",
        };
        // The two parts line up with the panes of a split.
        let overlay = div().absolute().inset_0().flex().gap(px(ISLAND_GAP)).map(|el| match side {
            None => el.child(rect(1.)),
            Some(Side::Left) => el.child(rect(ratio)).child(part(1. - ratio)),
            Some(Side::Right) => el.child(part(ratio)).child(rect(1. - ratio)),
        });
        Some(
            overlay
                .with_animation(id, Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint()), |el, t| {
                    el.opacity(t)
                })
                .into_any_element(),
        )
    }
}

/// What follows the pointer while a sidebar item is dragged: its icon and name in a chip.
pub(super) struct DragPreview {
    native: bool,
    label: SharedString,
    icon: String,
    color: Hsla,
    /// Where the row was grabbed, from its top left: the chip is drawn there, under the pointer.
    offset: Point<Pixels>,
}

impl DragPreview {
    pub fn new(dragged: &DraggedItem, offset: Point<Pixels>) -> Self {
        Self { native: false, label: dragged.label.clone(), icon: dragged.icon.clone(), color: dragged.color, offset }
    }
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p: AppPalette = cx.global::<Appearance>().app;
        if self.native {
            return div();
        }
        div()
            .pl((self.offset.x - px(14.)).max(px(0.)))
            .pt((self.offset.y - px(15.)).max(px(0.)))
            .child(
                div()
                    .h(px(30.))
                    .max_w(px(240.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(p.corner(8.))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .font_family(p.font_family)
                    .text_size(px(12.5))
                    .text_color(p.text)
                    .child(div().flex_shrink_0().child(icon_el(&self.icon, 14., self.color)))
                    .child(div().min_w_0().truncate().child(self.label.clone())),
            )
    }
}
