//! The session strip's Port Forwards button and its menu: what each forward carries, whether
//! it is listening, and why one failed. Clicking a forward that listens here copies its
//! address, for pasting into the program that uses it.

use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, ClickEvent, Context, FontWeight, SharedString, Window, div, prelude::*, px};
use gpui_component::menu::PopupMenuItem;
use gpui_component::tooltip::Tooltip;

use super::{SessionEntry, SessionKind, Workspace};
use crate::model::{ForwardKind, PortForward};
use crate::session::forward::{ForwardState, ForwardStatus};
use crate::theme::AppPalette;
use crate::ui::popup::Popup;
use crate::ui::widgets::{icon_el, plural};
use super::windows::EnterWindow as _;

/// How the Session's forwards are doing, in a few words: for the button's tooltip and name.
fn summary(forwards: &[ForwardStatus]) -> String {
    let failed = forwards.iter().filter(|f| matches!(f.state, ForwardState::Failed(_))).count();
    let starting = forwards.iter().filter(|f| f.state == ForwardState::Starting).count();
    let troubled = forwards.iter().filter(|f| matches!(f.state, ForwardState::Open { problem: Some(_), .. })).count();
    let total = forwards.len();
    match (failed, starting, troubled) {
        (0, 0, 0) if total == 1 => "Port forward: listening".into(),
        (0, 0, 0) => format!("Port forwards: all {total} listening"),
        (0, 0, _) => "Port forwards: a connection failed".into(),
        (0, n, _) if total == 1 && n == 1 => "Port forward: starting".into(),
        (0, n, _) => format!("Port forwards: {n} of {total} starting"),
        (n, _, _) if total == 1 && n == 1 => "Port forward: didn't start".into(),
        (n, _, _) => format!("Port forwards: {n} of {total} didn't start"),
    }
}

/// The address to copy for a forward that listens here, as programs are told to use it.
fn copy_address(forward: &PortForward) -> Option<String> {
    forward.kind.listens_here().then(|| format!("localhost:{}", forward.port))
}

/// A forward's first line in the menu: where it listens, and where that goes.
fn route_line(forward: &PortForward, host: &str) -> String {
    match forward.kind {
        ForwardKind::Local => format!("localhost:{} → {}", forward.port, forward.target()),
        ForwardKind::Remote => format!("{host}:{} → {}", forward.port, forward.target()),
        ForwardKind::Socks => format!("SOCKS proxy on localhost:{}", forward.port),
    }
}

/// A forward's second line: its state, and what clicking it does.
fn state_line(status: &ForwardStatus) -> (String, bool) {
    let here = status.forward.kind.listens_here();
    let network = if status.forward.open_to_network { ", open to the network" } else { "" };
    match &status.state {
        ForwardState::Starting => ("Starting…".into(), false),
        ForwardState::Failed(why) => (why.clone(), true),
        ForwardState::Open { problem: Some(why), .. } => (why.clone(), true),
        ForwardState::Open { connections, problem: None } => {
            let listening = if here { format!("Listening{network}") } else { format!("The server is listening{network}") };
            let text = match connections {
                0 if here => format!("{listening} · Click to copy the address"),
                0 => listening,
                n => format!("{listening} · {}", plural(*n, "connection")),
            };
            (text, false)
        }
    }
}

impl Workspace {
    /// The strip's Port Forwards button, for a connected SSH Session that has any: their
    /// count, amber once one failed. It opens the forwards menu.
    pub(super) fn forwards_strip_button(&self, entry: &SessionEntry, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = entry.ui.view.terminal()?;
        let forwards = &view.read(cx).forwards;
        if forwards.is_empty() {
            return None;
        }
        let id = entry.id();
        let open = self.w.forwards_menu.is_open() && self.w.forwards_menu_session == Some(id);
        let trouble = forwards
            .iter()
            .any(|f| matches!(f.state, ForwardState::Failed(_) | ForwardState::Open { problem: Some(_), .. }));
        let color = match (trouble, open) {
            (_, true) => p.active_text,
            (true, false) => p.warning,
            (false, false) => p.text_muted,
        };
        let tip: SharedString = summary(forwards).into();
        let label = tip.clone();
        Some(
            div()
                .id("forwards-toggle")
                .role(gpui::Role::Button)
                .aria_label(label)
                .aria_expanded(open)
                .tab_index(0)
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .h(px(24.))
                .px(px(8.))
                .mr(px(6.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(p.corner(7.))
                .border_1()
                .border_color(if trouble { p.warning.opacity(0.6) } else if open { p.brand.opacity(0.7) } else { p.border })
                .when(open, |el| el.bg(p.brand_soft))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .cursor_pointer()
                // Open, its count stays in the selection's ink: a hover darkens that fill instead.
                .hover(move |s| s.bg(if open { p.interactive_surface(p.brand_soft, p.active_text, false) } else { p.hover }))
                // Its hitbox hides the title bar's drag area: see `strip_action`.
                .occlude()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| this.toggle_forwards_menu(id, event, window, cx)))
                .child(icon_el(if trouble { "triangle-alert" } else { "arrow-right-left" }, 13., color))
                .child(forwards.len().to_string())
                .into_any_element(),
        )
    }

    /// Open the forwards menu of Session `id` below the button, or close it.
    fn toggle_forwards_menu(&mut self, id: usize, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.w.forwards_menu.is_open() {
            self.w.forwards_menu = Popup::default();
            self.w.forwards_menu_session = None;
            cx.notify();
            return;
        }
        let Some(entry) = self.sessions.get(id) else { return };
        let Some(view) = entry.ui.view.terminal().cloned() else { return };
        let forwards = view.read(cx).forwards.clone();
        let host = match (entry.project_id(), entry.kind()) {
            (Some(project), SessionKind::Ssh { host_id }) => Some((project.to_string(), host_id.clone())),
            _ => None,
        };
        let host_name = host.as_ref().and_then(|(_, h)| self.library.host(h)).map(|h| h.name.clone()).unwrap_or_else(|| "Server".into());
        let p = cx.global::<crate::theme::Appearance>().app;
        let ws = cx.entity().downgrade();
        // Read now: the menu's builder must not read the Workspace (see `nav::open_row_menu`).
        // Below the button: from the keyboard, its bottom-left corner; from the mouse, just
        // under the pointer, which is on the button.
        let at = event.position();
        let position = match event {
            ClickEvent::Keyboard(_) => gpui::point(at.x, at.y + px(4.)),
            _ => gpui::point(at.x - px(12.), at.y + px(14.)),
        };
        // The rows read each forward from the Session's view as they draw, so a forward that
        // starts, fails or takes a connection while the menu is open shows it at once.
        let live = view.downgrade();
        let rows: Vec<(usize, PortForward)> = forwards.iter().map(|f| (f.index, f.forward.clone())).collect();
        self.w.forwards_menu = Popup::open(position, Self::forwards_menu_of, window, cx, move |mut menu, _, _| {
            menu = menu.min_w(px(300.)).max_w(px(400.)).label(if rows.len() == 1 { "Port forward" } else { "Port forwards" });
            for (index, forward) in &rows {
                let index = *index;
                let route = route_line(forward, &host_name);
                let view = live.clone();
                let item = PopupMenuItem::element(move |_, cx| {
                    let status = view.upgrade().and_then(|v| v.read(cx).forwards.iter().find(|f| f.index == index).cloned());
                    let (icon, icon_color, state, bad) = match &status {
                        Some(status) => {
                            let (state, bad) = state_line(status);
                            let (icon, color) = match &status.state {
                                ForwardState::Starting => ("loader-circle", p.text_faint),
                                ForwardState::Failed(_) => ("circle-alert", p.danger),
                                ForwardState::Open { problem: Some(_), .. } => ("triangle-alert", p.warning),
                                ForwardState::Open { .. } => ("arrow-right-left", p.success),
                            };
                            (icon, color, state, bad)
                        }
                        None => ("unplug", p.text_faint, "Disconnected".to_string(), false),
                    };
                    // What went wrong in the menu's text color: red or amber on the hovered
                    // row's gray falls under 4.5:1. The icon carries the color.
                    let state_color = if bad { p.popover_text } else { p.text_muted };
                    div()
                        .py(px(3.))
                        .flex()
                        .items_start()
                        .gap(px(9.))
                        .child(div().pt(px(1.)).child(icon_el(icon, 14., icon_color)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(div().text_size(px(13.)).text_color(p.text).child(route.clone()))
                                .child(div().text_size(px(12.)).line_height(px(16.)).text_color(state_color).child(state)),
                        )
                });
                menu = menu.item(match copy_address(forward) {
                    Some(address) => {
                        let (ws, view) = (ws.clone(), live.clone());
                        item.on_click(move |_, _, cx| {
                            let listening = view.upgrade().is_some_and(|v| {
                                v.read(cx).forwards.iter().any(|f| f.index == index && matches!(f.state, ForwardState::Open { .. }))
                            });
                            let message = if listening {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(address.clone()));
                                format!("Copied {address}")
                            } else {
                                format!("Nothing to copy: {address} isn't listening.")
                            };
                            let _ = ws.update(cx, |this, cx| this.show_toast(message, cx));
                        })
                    }
                    None => item,
                });
            }
            if let Some((project_id, host_id)) = host.clone() {
                let ws = ws.clone();
                menu = menu.separator().item(super::menu_item("Edit port forwards…", None, &ws, move |this, window, cx| {
                    this.open_host_forwards(project_id.clone(), host_id.clone(), window, cx)
                }));
            }
            menu
        });
        self.w.forwards_menu_session = Some(id);
        cx.notify();
    }

    /// Close the forwards menu once it no longer belongs on screen: its Session isn't the one
    /// shown any more (switched, closed), or has no forwards left (disconnected). Called on
    /// every frame, so no path that changes either can leave it behind. The keyboard goes
    /// back to the Session when the menu had it.
    pub(super) fn close_stale_forwards_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.w.forwards_menu.is_open() {
            self.w.forwards_menu_session = None;
            return;
        }
        let shown = self.active_entry().map(|entry| entry.id());
        let has_forwards = |this: &Self| {
            let entry = this.active_entry()?;
            Some(!entry.ui.view.terminal()?.read(cx).forwards.is_empty())
        };
        let current = shown.is_some() && shown == self.w.forwards_menu_session && has_forwards(self) == Some(true);
        if !current {
            let had_focus = self.w.forwards_menu.contains_focus(window, cx);
            self.w.forwards_menu = Popup::default();
            self.w.forwards_menu_session = None;
            if had_focus {
                cx.defer_entered(window, |this, window, cx| this.focus_active(window, cx));
            }
            cx.notify();
        }
    }

    /// A Port Forward of Session `id` didn't start: say so where the user is looking.
    pub(super) fn forward_failed(&mut self, id: usize, forward: &PortForward, why: &str, cx: &mut Context<Self>) {
        let host = self.sessions.get(id).map(|entry| self.sessions.display_name(entry)).unwrap_or_default();
        self.show_toast_for(format!("{host}: port forward {} didn't start. {why}", forward.label()), std::time::Duration::from_secs(8), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(forward: PortForward, state: ForwardState) -> ForwardStatus {
        ForwardStatus { index: 0, forward, state }
    }

    #[test]
    fn the_summary_says_what_needs_attention_first() {
        let open = ForwardState::Open { connections: 0, problem: None };
        let one = [status(PortForward::local(5432, "db", 5432), open.clone())];
        assert_eq!(summary(&one), "Port forward: listening");
        let two = [one[0].clone(), status(PortForward::socks(1080), open.clone())];
        assert_eq!(summary(&two), "Port forwards: all 2 listening");
        let failed = [one[0].clone(), status(PortForward::socks(1080), ForwardState::Failed("taken".into()))];
        assert_eq!(summary(&failed), "Port forwards: 1 of 2 didn't start");
        let starting = [one[0].clone(), status(PortForward::socks(1080), ForwardState::Starting)];
        assert_eq!(summary(&starting), "Port forwards: 1 of 2 starting");
    }

    #[test]
    fn each_forward_says_where_it_listens_and_how_it_is_doing() {
        let local = PortForward::local(5432, "db.internal", 5432);
        assert_eq!(route_line(&local, "web01"), "localhost:5432 → db.internal:5432");
        assert_eq!(route_line(&PortForward::remote(8080, "localhost", 3000), "web01"), "web01:8080 → localhost:3000");
        assert_eq!(route_line(&PortForward::socks(1080), "web01"), "SOCKS proxy on localhost:1080");
        let idle = status(local.clone(), ForwardState::Open { connections: 0, problem: None });
        assert_eq!(state_line(&idle), ("Listening · Click to copy the address".into(), false));
        let busy = status(local.clone(), ForwardState::Open { connections: 2, problem: None });
        assert_eq!(state_line(&busy), ("Listening · 2 connections".into(), false));
        let remote = status(PortForward { open_to_network: true, ..PortForward::remote(8080, "localhost", 3000) }, ForwardState::Open { connections: 0, problem: None });
        assert_eq!(state_line(&remote), ("The server is listening, open to the network".into(), false));
        assert_eq!(copy_address(&local).as_deref(), Some("localhost:5432"));
        assert_eq!(copy_address(&PortForward::remote(8080, "localhost", 3000)), None);
    }
}
