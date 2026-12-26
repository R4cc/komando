//! Port Forward rows, shared by both forms: editing, reading and checking them.

use super::*;

/// One Port Forward in a form's list: which way, the port it listens on, where it goes.
pub(in crate::ui::workspace) struct ForwardRow {
    /// Tells rows apart in element ids while rows are added and removed.
    pub(super) key: usize,
    pub(super) kind: ForwardKind,
    pub(super) port: Entity<InputState>,
    /// Kept while the row is SOCKS, which has no address, for switching back.
    pub(super) to_host: Entity<InputState>,
    pub(super) to_port: Entity<InputState>,
    pub(super) open_to_network: bool,
}

/// The Port Forwards of a form's rows, after `inherited` (the Project's, in the host form).
pub(super) fn read_forward_rows(rows: &[ForwardRow], inherited: &[PortForward], cx: &App) -> Result<Vec<PortForward>, String> {
    let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
    let fields: Vec<ForwardFields> = rows
        .iter()
        .map(|row| ForwardFields {
            kind: row.kind,
            port: text(&row.port),
            to_host: text(&row.to_host),
            to_port: text(&row.to_port),
            open_to_network: row.open_to_network,
        })
        .collect();
    parse_forwards(&fields, inherited)
}

/// What one Port Forward row holds, as typed.
struct ForwardFields {
    kind: ForwardKind,
    port: String,
    to_host: String,
    to_port: String,
    open_to_network: bool,
}

/// Port Forwards from what was typed. Empty rows are skipped. An empty address is
/// "localhost" (the host itself, for a Local forward), and an empty port the one it listens
/// on. Two forwards can't listen on the same port in the same place, nor on one of
/// `inherited`'s.
fn parse_forwards(rows: &[ForwardFields], inherited: &[PortForward]) -> Result<Vec<PortForward>, String> {
    let mut forwards: Vec<(usize, PortForward)> = vec![];
    for (i, row) in rows.iter().enumerate() {
        let n = i + 1;
        let (port, to_host, to_port) = (row.port.trim(), row.to_host.trim(), row.to_port.trim());
        let has_target = row.kind.has_target();
        if port.is_empty() && (!has_target || (to_host.is_empty() && to_port.is_empty())) {
            continue;
        }
        let Some(port) = Some(port).filter(|p| !p.is_empty()).and_then(parse_port) else {
            return Err(format!("Type the port that port forward {n} listens on, from 1 to 65535."));
        };
        let forward = if has_target {
            let to_port = if to_port.is_empty() { Some(port) } else { parse_port(to_port) };
            let Some(to_port) = to_port else {
                return Err(format!("The port that port forward {n} goes to is a number from 1 to 65535."));
            };
            // Typed as [fd00::5] from habit: the brackets aren't part of the address.
            let to_host = to_host.trim_start_matches('[').trim_end_matches(']');
            let to_host = if to_host.is_empty() { "localhost" } else { to_host };
            PortForward { kind: row.kind, port, to_host: to_host.to_string(), to_port, open_to_network: row.open_to_network }
        } else {
            PortForward { open_to_network: row.open_to_network, ..PortForward::socks(port) }
        };
        let place = if forward.kind.listens_here() { "on this computer" } else { "on the host" };
        let same = |other: &PortForward| other.same_listener(&forward);
        if let Some(project) = inherited.iter().find(|other| same(other)) {
            return Err(format!(
                "Port forward {n} listens on port {port} {place}, as the project's \"{}\" does. Pick another port, or \
                 leave out the project's forwards.",
                project.label()
            ));
        }
        if let Some((earlier, _)) = forwards.iter().find(|(_, other)| same(other)) {
            return Err(format!("Port forwards {earlier} and {n} both listen on port {port} {place}. Pick another port for one of them."));
        }
        forwards.push((n, forward));
    }
    Ok(forwards.into_iter().map(|(_, forward)| forward).collect())
}

/// Whether one of a project's forwards listens on the same port, in the same place, as one of
/// the own forwards of `hosts` (its hosts that open the project's forwards too).
pub(super) fn clash_with_hosts(project: &[PortForward], hosts: &[(&str, &[PortForward])]) -> Result<(), String> {
    for forward in project {
        let same = |other: &&PortForward| other.same_listener(forward);
        if let Some((host, own)) = hosts.iter().find_map(|(host, own)| own.iter().find(same).map(|own| (host, own))) {
            let place = if forward.kind.listens_here() { "on this computer" } else { "on the host" };
            return Err(format!(
                "The project's port forward \"{}\" listens on port {} {place}, as {host}'s own \"{}\" does. Pick another \
                 port, or have {host} leave out the project's forwards.",
                forward.label(),
                forward.port,
                own.label()
            ));
        }
    }
    Ok(())
}

/// Below a form's Port Forwards: when they open. Each row says what it does itself.
const FORWARDS_HINT: &str = "Forwards open while a session of the host is connected.";

/// A form's Port Forwards before there are any.
const FORWARDS_EMPTY: &str =
    "Reach something only the host can see, such as a database, through a port on this computer. Or the other way round.";

/// What a Port Forward row does, in words, from what is typed in it so far.
fn forward_summary(kind: ForwardKind, port: &str, to_host: &str, to_port: &str, open_to_network: bool) -> String {
    let port = if port.is_empty() { "…" } else { port };
    let to_host = if to_host.is_empty() { "localhost" } else { to_host };
    let to_port = if to_port.is_empty() { port } else { to_port };
    let summary = match kind {
        ForwardKind::Local => format!("Port {port} on this computer reaches {to_host}:{to_port} from the host"),
        ForwardKind::Remote => format!("Port {port} on the host reaches {to_host}:{to_port} from this computer"),
        ForwardKind::Socks => format!("A SOCKS proxy on port {port} of this computer: programs using it connect from the host"),
    };
    match (open_to_network, kind.listens_here()) {
        (false, _) => summary,
        (true, true) => format!("{summary}. Open to your network"),
        (true, false) => format!("{summary}. Open to the host's network"),
    }
}

impl Workspace {
    // ---- port forwards (both forms) -----------------------------------------------------

    /// Open the host form on its Port Forwards page (from the session strip's forwards menu).
    pub(in crate::ui::workspace) fn open_host_forwards(&mut self, project_id: String, host_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_edit_host(project_id, host_id, window, cx);
        if let Some(form) = self.host_form() {
            form.tab = FormTab::Forwards;
        }
    }

    pub(super) fn host_forward_pane(&self, form: &HostForm, project: Option<&Project>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let project_forwards = project.map(|pr| pr.port_forwards.clone()).unwrap_or_default();
        let inherited = (!project_forwards.is_empty()).then(|| {
            let hint = format!("Set in the project: {}.", project_forwards.iter().map(PortForward::label).collect::<Vec<_>>().join(", "));
            group(
                p,
                vec![setting_row(
                    p,
                    "Open the project's forwards too",
                    &hint,
                    switch("hf-project-forwards".into(), "Open the project's forwards too", form.use_project_forwards, p)
                        .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| {
                            if let Some(form) = this.host_form() {
                                form.use_project_forwards = !form.use_project_forwards;
                                form.error = None;
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )],
            )
        });
        let title = if project_forwards.is_empty() { "Port forwards" } else { "Its own" };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .children(inherited)
            .child(settings_block(title, p, self.forward_list("hf-fw", &form.forwards, p, cx)))
            .into_any_element()
    }

    pub(super) fn project_forward_pane(&self, form: &ProjectForm, hosts: &[&Host], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let list = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.forward_list("pf-fw", &form.forwards, p, cx))
            .when(!form.forwards.is_empty(), |el| el.children(reach_note(hosts, |h| h.use_project_forwards, p)));
        settings_block("Port forwards", p, list.into_any_element())
    }

    /// A form row for a Port Forward, empty (a Local one) or filled from a saved one.
    pub(super) fn forward_row(&mut self, forward: Option<&PortForward>, window: &mut Window, cx: &mut Context<Self>) -> ForwardRow {
        let number = |n: u16| if n == 0 { String::new() } else { n.to_string() };
        let port = self.form_input("5432", &forward.map_or(String::new(), |f| number(f.port)), window, cx);
        let to_host = self.form_input("localhost", forward.map_or("", |f| f.to_host.as_str()), window, cx);
        // A port that is the same as the one listened on stays empty: "same" says so.
        let to_port = forward.filter(|f| f.to_port != f.port).map_or(String::new(), |f| number(f.to_port));
        let to_port = self.form_input("same", &to_port, window, cx);
        self.next_jump_row += 1;
        ForwardRow {
            key: self.next_jump_row,
            kind: forward.map_or(ForwardKind::Local, |f| f.kind),
            port,
            to_host,
            to_port,
            open_to_network: forward.is_some_and(|f| f.open_to_network),
        }
    }

    fn add_forward_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.forward_row(None, window, cx);
        let port = row.port.clone();
        if let Some(rows) = self.shared_form().map(|f| f.forwards) {
            rows.push(row);
            port.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    /// Change the row with `key`, if the form still has it.
    fn update_forward_row(&mut self, key: usize, change: impl FnOnce(&mut ForwardRow)) {
        let Some(form) = self.shared_form() else { return };
        if let Some(row) = form.forwards.iter_mut().find(|r| r.key == key) {
            change(row);
        }
        *form.error = None;
    }

    /// Take the row with `key` out. A complaint about it, or one that counts the rows, goes too.
    pub(super) fn remove_forward_row(&mut self, key: usize) {
        if let Some(form) = self.shared_form() {
            form.forwards.retain(|r| r.key != key);
            *form.error = None;
        }
    }

    /// The Port Forwards of a form, one row each: which way, the port it listens on, where it
    /// goes, and whether other computers may connect. A SOCKS row has no address: the program
    /// using it says where to go.
    fn forward_list(&self, prefix: &'static str, rows: &[ForwardRow], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use gpui_component::button::Button;
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let (kind_width, port_width, actions_width) = (104., 72., 64.);
        let column_label = |text: &'static str| div().text_size(px(11.5)).text_color(p.text_faint).child(text);
        // The column names on a tinted strip at the top of the card.
        let header = div()
            .flex()
            .gap(px(8.))
            .pl(px(36.))
            .pr(px(14.))
            .py(px(8.))
            .border_b_1()
            .border_color(p.border)
            .bg(p.hover.opacity(0.5))
            .child(column_label("Type").w(px(kind_width)).flex_shrink_0())
            .child(column_label("Listens on").w(px(port_width)).flex_shrink_0())
            .child(div().w(px(14.)).flex_shrink_0())
            .child(column_label("Goes to").flex_1().min_w_0())
            .child(column_label("Port").w(px(port_width)).flex_shrink_0())
            .child(div().w(px(actions_width)).flex_shrink_0());
        let any = !rows.is_empty();
        let count = rows.len();
        let ws = cx.entity().downgrade();
        let rows = rows.iter().enumerate().map(|(i, row)| {
            let (key, kind, n) = (row.key, row.kind, i + 1);
            let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
            let summary = forward_summary(kind, &text(&row.port), &text(&row.to_host), &text(&row.to_port), row.open_to_network);
            let ws = ws.clone();
            let kind_picker = Button::new((prefix, 200 + key * 4))
                .w_full()
                .accessibility_label(format!("Type of port forward {n}: {}", kind.label()))
                .bg(p.popover)
                .text_color(p.popover_text)
                .border_color(p.input)
                .label(kind.label())
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for choice in ForwardKind::ALL {
                        let ws = ws.clone();
                        menu = menu.item(PopupMenuItem::new(choice.label()).checked(choice == kind).on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |this, cx| {
                                this.update_forward_row(key, |row| row.kind = choice);
                                cx.notify();
                            });
                        }));
                    }
                    menu
                });
            let target = if kind.has_target() {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&row.to_host)))
                    .child(div().w(px(port_width)).flex_shrink_0().child(Input::new(&row.to_port)))
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(32.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(p.corner(7.))
                    .bg(p.hover)
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(div().truncate().child("Wherever each program asks"))
            };
            let open = row.open_to_network;
            let (network_tip, network_label) = match (kind.listens_here(), open) {
                (true, false) => ("Only this computer can connect. Click to open it to your network.", "Open to the network"),
                (true, true) => ("Other computers on your network can connect. Click to allow only this computer.", "Open to the network"),
                (false, false) => ("Only the host itself can connect. Click to open it to the host's network.", "Open to the network"),
                (false, true) => (
                    "Other computers on the host's network can connect, if its sshd allows it (GatewayPorts). Click to allow only the host.",
                    "Open to the network",
                ),
            };
            // Like `icon_button`, with the icon in the active color while it is on.
            let network = div()
                .id((prefix, 201 + key * 4))
                .role(gpui::Role::Button)
                .tab_index(0)
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .size(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(p.corner(7.))
                .cursor_pointer()
                .when(open, |el| el.bg(p.brand_soft))
                .when(!open, |el| el.hover(move |s| s.bg(p.hover)))
                .child(icon_el("globe", 16., if open { p.active_text } else { p.text_muted }))
                .aria_label(format!("{network_label}: port forward {n}"))
                .aria_toggled(if open { gpui::Toggled::True } else { gpui::Toggled::False })
                .tooltip(move |window, cx| Tooltip::new(network_tip).build(window, cx))
                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                    this.update_forward_row(key, |row| row.open_to_network = !row.open_to_network);
                    cx.notify();
                }));
            let line = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(14.)).flex_shrink_0().text_size(px(12.)).text_color(p.text_faint).child(format!("{n}")))
                .child(div().w(px(kind_width)).flex_shrink_0().child(kind_picker))
                .child(div().w(px(port_width)).flex_shrink_0().child(Input::new(&row.port)))
                .child(div().w(px(14.)).flex_shrink_0().flex().justify_center().child(icon_el("arrow-right", 13., p.text_faint)))
                .child(target)
                .child(
                    div()
                        .w(px(actions_width))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(network)
                        .child(
                            icon_button((prefix, 202 + key * 4), "x", p)
                                .aria_label(format!("Remove port forward {n}"))
                                .tooltip(|window, cx| Tooltip::new("Remove port forward").build(window, cx))
                                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                                    this.remove_forward_row(key);
                                    cx.notify();
                                })),
                        ),
                );
            // Under the fields, what this forward does in words, in place of a legend of types.
            let summary = div()
                .pl(px(22.))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(11.5))
                .text_color(p.text_faint)
                .when(open, |el| el.child(icon_el("globe", 11., p.text_faint)))
                .child(div().min_w_0().truncate().child(summary));
            div()
                .px(px(14.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .when(i + 1 < count, |el| el.border_b_1().border_color(p.border))
                .child(line)
                .child(summary)
        });
        let add = icon_text_button((prefix, 99usize), "plus", "Add port forward", ButtonKind::Ghost, p)
            .px(px(10.))
            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.add_forward_row(window, cx)));
        let card = div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.surface).flex().flex_col();
        let card = if any {
            card.child(header).children(rows).child(div().px(px(8.)).py(px(6.)).border_t_1().border_color(p.border).flex().child(add))
        } else {
            // Nothing yet: what a forward is for, and the way to add one.
            card.child(
                div()
                    .px(px(18.))
                    .py(px(22.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(icon_el("arrow-right-left", 18., p.text_faint))
                    .child(div().text_size(px(13.)).font_weight(crate::theme::MEDIUM).text_color(p.text).child("No port forwards"))
                    .child(
                        div()
                            .max_w(px(380.))
                            .text_center()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(p.text_muted)
                            .child(FORWARDS_EMPTY),
                    )
                    .child(add),
            )
        };
        div().flex().flex_col().gap(px(10.)).child(card).child(hint_text(FORWARDS_HINT.into(), p)).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_summary_says_what_a_row_does() {
        assert_eq!(
            forward_summary(ForwardKind::Local, "5432", "db", "", false),
            "Port 5432 on this computer reaches db:5432 from the host"
        );
        assert_eq!(
            forward_summary(ForwardKind::Remote, "8080", "", "3000", true),
            "Port 8080 on the host reaches localhost:3000 from this computer. Open to the host's network"
        );
        assert!(forward_summary(ForwardKind::Socks, "", "", "", true).starts_with("A SOCKS proxy on port … of this computer"));
    }

    fn row(kind: ForwardKind, port: &str, to_host: &str, to_port: &str) -> ForwardFields {
        ForwardFields { kind, port: port.into(), to_host: to_host.into(), to_port: to_port.into(), open_to_network: false }
    }

    #[test]
    fn port_forward_rows_fill_in_what_was_left_empty() {
        let rows = [
            row(ForwardKind::Local, "5432", "", ""),
            row(ForwardKind::Remote, "8080", "[::1]", "3000"),
            // A SOCKS row keeps an address typed before switching to it, and ignores it.
            row(ForwardKind::Socks, "1080", "old.lan", "22"),
            row(ForwardKind::Local, "", "", ""),
        ];
        assert_eq!(
            parse_forwards(&rows, &[]).unwrap(),
            [PortForward::local(5432, "localhost", 5432), PortForward::remote(8080, "::1", 3000), PortForward::socks(1080)]
        );
    }

    #[test]
    fn port_forward_rows_say_what_is_wrong() {
        let err = |rows: &[ForwardFields], inherited: &[PortForward]| parse_forwards(rows, inherited).unwrap_err();
        assert_eq!(err(&[row(ForwardKind::Local, "", "db", "5432")], &[]), "Type the port that port forward 1 listens on, from 1 to 65535.");
        assert_eq!(err(&[row(ForwardKind::Local, "5432", "db", "x")], &[]), "The port that port forward 1 goes to is a number from 1 to 65535.");
        assert_eq!(
            err(&[row(ForwardKind::Local, "8080", "a", ""), row(ForwardKind::Socks, "8080", "", "")], &[]),
            "Port forwards 1 and 2 both listen on port 8080 on this computer. Pick another port for one of them."
        );
        assert_eq!(
            err(&[row(ForwardKind::Remote, "5432", "", "")], &[PortForward::remote(5432, "localhost", 5432)]),
            "Port forward 1 listens on port 5432 on the host, as the project's \"Remote 5432 → localhost:5432\" does. Pick \
             another port, or leave out the project's forwards."
        );
        // The same port on this computer and on the host is no clash.
        assert!(parse_forwards(&[row(ForwardKind::Local, "8080", "", ""), row(ForwardKind::Remote, "8080", "", "")], &[]).is_ok());
    }

    #[test]
    fn a_projects_forwards_may_not_clash_with_its_hosts_own() {
        let db_own = [PortForward::local(5432, "localhost", 5432)];
        let web_own = [PortForward::remote(5432, "localhost", 5432)];
        let hosts: [(&str, &[PortForward]); 2] = [("web", &web_own), ("db", &db_own)];
        assert!(clash_with_hosts(&[PortForward::socks(1080)], &hosts).is_ok());
        assert_eq!(
            clash_with_hosts(&[PortForward::socks(1080), PortForward::socks(5432)], &hosts).unwrap_err(),
            "The project's port forward \"SOCKS on 5432\" listens on port 5432 on this computer, as db's own \"5432 → \
             localhost:5432\" does. Pick another port, or have db leave out the project's forwards."
        );
    }
}
