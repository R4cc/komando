//! The host form's Sessions page: a list of the Host's kinds of Session beside the settings of
//! the one picked. Each is added, switched on or off and removed on its own; one of them is
//! what a click on the Host opens.

use super::*;
use super::ftp_server::{FTP_ABOUT, ftp_summary, read_ftp_row};
use gpui_component::menu::PopupMenu;
use crate::ui::popup::{Popup, item as menu_item};
use crate::ui::widgets::{icon_text_button_enabled, row_action_button, tag};

/// One Remote Desktop in the host form: switched on or off, with its settings.
pub(in crate::ui::workspace) struct DesktopRow {
    pub(super) protocol: Protocol,
    pub(super) on: bool,
    pub(super) port: Entity<InputState>,
    /// RDP only.
    pub(super) user: Entity<InputState>,
    pub(super) domain: Entity<InputState>,
    /// A new password, saved to the Vault with the form.
    pub(super) password: Entity<InputState>,
    /// The Credential it had when the form opened, kept unless replaced or forgotten.
    pub(super) saved: Option<CredentialId>,
    pub(super) forget_saved: bool,
    pub(super) through_ssh: bool,
    /// Its toolbar's options, kept as they are through an edit.
    viewer: crate::model::ViewerOptions,
}

/// A Remote Desktop read from the host form, with a new password to put in the Vault. `None`
/// when it is switched off.
pub(super) fn read_desktop_row(row: &DesktopRow, cx: &App) -> Result<Option<(Desktop, Option<String>)>, String> {
    if !row.on {
        return Ok(None);
    }
    let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
    let name = row.protocol.label();
    let port = match text(&row.port) {
        port if port.is_empty() => row.protocol.default_port(),
        port => port.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("The {name} port is a number from 1 to 65535."))?,
    };
    let (user, domain) = match row.protocol {
        Protocol::Rdp => (Some(text(&row.user)).filter(|u| !u.is_empty()), Some(text(&row.domain)).filter(|d| !d.is_empty())),
        _ => (None, None),
    };
    let password = row.password.read(cx).value().to_string();
    let desktop = Desktop {
        port,
        user,
        domain,
        credential: row.saved.clone().filter(|_| !row.forget_saved),
        through_ssh: row.through_ssh,
        viewer: row.viewer,
    };
    Ok(Some((desktop, (!password.is_empty()).then_some(password))))
}

/// Whether a kind of Session is switched on in the host form.
fn form_on(form: &HostForm, protocol: Protocol) -> bool {
    match protocol {
        Protocol::Ssh => form.terminal,
        Protocol::Sftp => form.files,
        Protocol::Telnet => form.telnet,
        Protocol::Ftp => form.ftp.on,
        desktop => form.desktops.iter().any(|row| row.protocol == desktop && row.on),
    }
}

fn set_form_on(form: &mut HostForm, protocol: Protocol, on: bool) {
    match protocol {
        Protocol::Ssh => form.terminal = on,
        Protocol::Sftp => form.files = on,
        Protocol::Telnet => form.telnet = on,
        Protocol::Ftp => form.ftp.on = on,
        desktop => {
            if let Some(row) = form.desktops.iter_mut().find(|row| row.protocol == desktop) {
                row.on = on;
            }
        }
    }
}

/// The kinds of Session switched on in the host form, in tab order.
fn form_sessions(form: &HostForm) -> Vec<Protocol> {
    Protocol::ALL.into_iter().filter(|protocol| form_on(form, *protocol)).collect()
}

/// A Host can't open with a Session it no longer has: the first one left instead.
fn keep_default_offered(form: &mut HostForm) {
    let offered = form_sessions(form);
    if !offered.contains(&form.opens) {
        form.opens = offered.first().copied().unwrap_or(Protocol::Ssh);
    }
}

/// Add a kind of Session to the Sessions page's list (in tab order), switched on and picked.
pub(super) fn add_form_session(form: &mut HostForm, protocol: Protocol) {
    if !form.listed.contains(&protocol) {
        form.listed.push(protocol);
        form.listed.sort_by_key(|listed| Protocol::ALL.iter().position(|p| p == listed));
    }
    set_form_on(form, protocol, true);
    form.session = protocol;
    form.error = None;
    keep_default_offered(form);
}

/// Switch a kind of Session off and take it out of the list; the one after it is picked.
fn remove_form_session(form: &mut HostForm, protocol: Protocol) {
    let at = form.listed.iter().position(|p| *p == protocol);
    set_form_on(form, protocol, false);
    form.listed.retain(|p| *p != protocol);
    if form.session == protocol {
        let next = at.and_then(|at| form.listed.get(at).or_else(|| form.listed.last()));
        form.session = next.copied().unwrap_or(form.opens);
    }
    form.error = None;
    keep_default_offered(form);
}

/// What can't be saved about a switched-on kind of Session, if anything.
fn session_problem(form: &HostForm, protocol: Protocol, cx: &App) -> Option<String> {
    match protocol {
        Protocol::Telnet => telnet_port(form, cx).is_none().then(|| "The Telnet port is a number from 1 to 65535.".to_string()),
        Protocol::Ftp => read_ftp_row(&form.ftp, cx).err(),
        Protocol::Ssh | Protocol::Sftp => None,
        desktop => form.desktops.iter().find(|row| row.protocol == desktop).and_then(|row| read_desktop_row(row, cx).err()),
    }
}

/// The first listed kind of Session that can't be saved as it is.
pub(super) fn first_invalid_session(form: &HostForm, cx: &App) -> Option<Protocol> {
    form.listed.iter().copied().find(|&protocol| form_on(form, protocol) && session_problem(form, protocol, cx).is_some())
}

/// What a kind of Session is for, under its name.
fn session_about(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Ssh => "A shell over SSH, with its startup commands and port forwards.",
        Protocol::Sftp => "Its files over SFTP, on a connection of their own. Also for servers that allow SFTP only.",
        Protocol::Telnet => TELNET_ABOUT,
        Protocol::Ftp => FTP_ABOUT,
        desktop => desktop_about(desktop),
    }
}

/// What a kind of Session is set to, in a line under its name in the list.
fn session_line(form: &HostForm, protocol: Protocol, cx: &App) -> SharedString {
    if crate::policy::current().blocks(protocol) {
        return crate::policy::MANAGED.into();
    }
    if !form_on(form, protocol) {
        return "Off".into();
    }
    match protocol {
        Protocol::Ssh => "Shell over SSH".into(),
        Protocol::Sftp => "File transfer over SFTP".into(),
        Protocol::Telnet => telnet_summary(form, cx),
        Protocol::Ftp => ftp_summary(&form.ftp, cx),
        desktop => form.desktops.iter().find(|row| row.protocol == desktop).map(|row| desktop_summary(row, cx)).unwrap_or_default(),
    }
}

/// The width of the Sessions page's list.
const LIST_WIDTH: f32 = 280.;
const NARROW_LIST_WIDTH: f32 = 196.;

impl Workspace {
    // ---- remote desktops in the host form ----------------------------------------------

    pub(super) fn desktop_row(&mut self, protocol: Protocol, desktop: Option<&Desktop>, window: &mut Window, cx: &mut Context<Self>) -> DesktopRow {
        let default = protocol.default_port().to_string();
        let port = desktop.map(|d| d.port).filter(|p| *p != protocol.default_port()).map(|p| p.to_string()).unwrap_or_default();
        let user = desktop.and_then(|d| d.user.clone()).unwrap_or_default();
        let domain = desktop.and_then(|d| d.domain.clone()).unwrap_or_default();
        DesktopRow {
            protocol,
            on: desktop.is_some(),
            port: self.form_input(&default, &port, window, cx),
            user: self.form_input("The host's user", &user, window, cx),
            domain: self.form_input("None (local account)", &domain, window, cx),
            password: {
                let field = cx.new(|cx| InputState::new(window, cx).masked(true));
                let sub = cx.subscribe_entered(&field, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_form(window, cx);
                    }
                });
                self._subscriptions.push(sub);
                field
            },
            saved: desktop.and_then(|d| d.credential.clone()),
            forget_saved: false,
            // A new desktop connects straight to the Host, like other viewers do: many SSH
            // servers refuse tunnels. The hint suggests the SSH session for VNC.
            through_ssh: desktop.is_some_and(|d| d.through_ssh),
            viewer: desktop.map_or_else(crate::model::ViewerOptions::for_new_desktop, |d| d.viewer),
        }
    }

    fn update_desktop_row(&mut self, index: usize, change: impl FnOnce(&mut DesktopRow)) {
        if let Some(form) = self.host_form() {
            change(&mut form.desktops[index]);
            form.error = None;
            keep_default_offered(form);
        }
    }

    /// Change the host form's Sessions, then let a click on the Host open one it still has.
    fn change_form_sessions(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut HostForm)) {
        if let Some(form) = self.host_form() {
            change(form);
            keep_default_offered(form);
        }
        cx.notify();
    }

    /// Open a menu of the Sessions page below the button clicked, or close the one open.
    fn toggle_form_menu(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>, build: impl FnOnce(PopupMenu) -> PopupMenu + 'static) {
        if std::mem::take(&mut self.w.form_menu_open_at_press) {
            self.w.form_menu = Popup::default();
            cx.notify();
            return;
        }
        // As the title bar's menus open: from the keyboard, at the button's bottom-left corner;
        // from the mouse, just under the pointer, which is on the button.
        let at = event.position();
        let position = match event {
            ClickEvent::Keyboard(_) => gpui::point(at.x, at.y + px(4.)),
            _ => gpui::point(at.x - px(12.), at.y + px(14.)),
        };
        self.w.form_menu = Popup::open(position, Self::form_menu_of, window, cx, move |menu, _, _| build(menu));
        cx.notify();
    }

    /// The Sessions page's "Add session": a menu of the kinds of Session not in its list yet.
    pub(super) fn add_session_button(&self, form: &HostForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let missing: Vec<Protocol> = Protocol::ALL.into_iter().filter(|p| !form.listed.contains(p)).collect();
        let enabled = !missing.is_empty();
        let ws = cx.entity().downgrade();
        icon_text_button_enabled("hf-add-session", "plus", "Add session", ButtonKind::Secondary, enabled, p)
            .aria_expanded(self.w.form_menu.is_open())
            .when(!enabled, |el| el.tooltip(|window, cx| Tooltip::new("Every kind of session is listed").build(window, cx)))
            .capture_any_mouse_down(cx.listener_in(|this, _: &gpui::MouseDownEvent, _, _| {
                this.w.form_menu_open_at_press = this.w.form_menu.is_open();
            }))
            .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                if !enabled {
                    return;
                }
                let (missing, ws) = (missing.clone(), ws.clone());
                this.toggle_form_menu(event, window, cx, move |mut menu| {
                    menu = menu.min_w(px(200.));
                    for protocol in missing {
                        let blocked = crate::policy::current().blocks(protocol);
                        let item = menu_item(protocol.session_label(), Some(protocol.icon()), &ws, move |this, _, cx| {
                            this.change_form_sessions(cx, |form| add_form_session(form, protocol))
                        });
                        menu = menu.item(item.disabled(blocked));
                    }
                    menu
                });
            }))
            .into_any_element()
    }

    /// The Sessions page: the Host's kinds of Session in a list on the left, in tab order, and
    /// the settings of the one picked on the right. A kind with no settings of its own (the
    /// terminal, files) points to the pages that hold them.
    pub(super) fn host_sessions_pane(&self, form: &HostForm, project: Option<&Project>, wide: bool, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let picked = if form.listed.contains(&form.session) { Some(form.session) } else { form.listed.first().copied() };
        let items: Vec<AnyElement> = form.listed.iter().map(|&protocol| self.session_item(form, protocol, picked == Some(protocol), wide, p, cx)).collect();
        let list = div()
            .id("hf-session-list")
            .role(gpui::Role::TabList)
            .aria_label("Sessions")
            .w(px(if wide { LIST_WIDTH } else { NARROW_LIST_WIDTH }))
            .h_full()
            .flex_shrink_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(p.border)
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(items);
        let detail = match picked {
            Some(protocol) => self.session_detail(form, protocol, project, p, cx),
            None => no_sessions(p),
        };
        let detail = div()
            // One per kind, so each opens scrolled to its top.
            .id(SharedString::from(format!("hf-session-detail-{picked:?}")))
            .role(gpui::Role::TabPanel)
            .aria_label(picked.map_or("Sessions", |protocol| protocol.session_label()))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            // The same margins as the form's other pages.
            .px(px(24.))
            .pt(px(20.))
            .pb(px(28.))
            .child(detail);
        div().flex_1().min_h_0().flex().border_t_1().border_color(p.border).child(list).child(detail).into_any_element()
    }

    /// One kind of Session in the list: its icon, name and what it is set to, whether a click
    /// on the Host opens it, and a menu to make it do so or to remove it. Picked, it is drawn
    /// as the form's rail draws its page.
    fn session_item(&self, form: &HostForm, protocol: Protocol, picked: bool, wide: bool, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let on = form_on(form, protocol) && !crate::policy::current().blocks(protocol);
        let default = on && form.opens == protocol;
        // After a failed save, the ones to fix say so.
        let problem = on && form.error.is_some() && session_problem(form, protocol, cx).is_some();
        let name = protocol.session_label();
        let id = format!("{protocol:?}");
        let line: SharedString = if problem { "Check its settings".into() } else { session_line(form, protocol, cx) };
        let row_group = SharedString::from(format!("hf-session-{id}"));
        let ws = cx.entity().downgrade();
        // As a sidebar row's ⋯: there while the row is hovered, focused or picked, its room kept
        // otherwise so nothing moves when it shows.
        let more = row_action_button(SharedString::from(format!("hf-session-more-{id}")), "ellipsis", p)
            .aria_label(format!("{name} actions"))
            .tooltip(|window, cx| Tooltip::new("More actions").build(window, cx))
            .flex_shrink_0()
            .when(!picked, |el| el.opacity(0.).group_hover(row_group.clone(), |s| s.opacity(1.)).focus(|s| s.opacity(1.)))
            .capture_any_mouse_down(cx.listener_in(|this, _: &gpui::MouseDownEvent, _, _| {
                this.w.form_menu_open_at_press = this.w.form_menu.is_open();
            }))
            .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                // The row is picked too, so the menu's choices are about what is in sight.
                if let Some(form) = this.host_form() {
                    form.session = protocol;
                }
                let ws = ws.clone();
                this.toggle_form_menu(event, window, cx, move |menu| {
                    let open_by_default = menu_item("Open by default", Some("mouse-pointer-click"), &ws, move |this, _, cx| {
                        this.change_form_sessions(cx, |form| form.opens = protocol)
                    });
                    menu.min_w(px(190.))
                        .item(open_by_default.disabled(!on || default))
                        .separator()
                        .item(menu_item("Remove", Some("trash"), &ws, move |this, _, cx| {
                            this.change_form_sessions(cx, |form| remove_form_session(form, protocol))
                        }))
                });
                cx.stop_propagation();
            }));
        // On the picked row's fill, its content in the selection's colors.
        let tp = if picked { p.highlighted() } else { p };
        let text_color = match (picked, on) {
            (true, _) => p.active_text,
            (false, true) => p.text,
            (false, false) => p.text_muted,
        };
        let name_row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().min_w_0().truncate().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(text_color).child(name))
            // Narrow, a mark rather than the word, so the name keeps its room.
            .when(default && !wide, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!("hf-session-default-mark-{id}")))
                        .flex_shrink_0()
                        .tooltip(|window, cx| Tooltip::new("Opens by default").build(window, cx))
                        .child(icon_el("mouse-pointer-click", 12., tp.text_muted)),
                )
            })
            .when(default && wide, |el| el.child(tag("Default", tp.text_muted, tp).flex_shrink_0()));
        div()
            .id(row_group.clone())
            .group(row_group)
            .role(gpui::Role::Tab)
            .aria_label(name)
            .aria_selected(picked)
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
            .flex_shrink_0()
            .min_h(px(if wide { 56. } else { 44. }))
            .pl(px(10.))
            .pr(px(6.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            // Concentric with the 32px badge's 9px corners and the 10px of room around it.
            .rounded(p.corner(12.))
            .when(picked, |el| el.bg(p.active))
            .when(!picked, |el| el.hover(|s| s.bg(p.hover)))
            .cursor_pointer()
            .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                if let Some(form) = this.host_form() {
                    form.session = protocol;
                }
                cx.notify();
            }))
            .child(badge(protocol.icon(), if on { tp.brand } else { tp.text_faint }, if wide { 32. } else { 28. }))
            .child(
                div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(name_row).when(wide, |el| {
                    el.child(div().truncate().text_size(px(12.)).text_color(if problem && !picked { p.danger } else { tp.text_muted }).child(line))
                }),
            )
            .child(more)
            .into_any_element()
    }

    /// The picked kind of Session: what it is and its switch, then its settings, titled and
    /// grouped as the form's other pages are.
    fn session_detail(&self, form: &HostForm, protocol: Protocol, project: Option<&Project>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let managed = crate::policy::current().blocks(protocol);
        let on = form_on(form, protocol) && !managed;
        let name = protocol.session_label();
        let id = format!("{protocol:?}");
        let enabled = switch(format!("hf-session-on-{id}").into(), format!("{name} enabled"), on, p).on_click(cx.listener_in(
            move |this, _: &ClickEvent, _, cx| {
                this.change_form_sessions(cx, |form| {
                    set_form_on(form, protocol, !on);
                    form.error = None;
                })
            },
        ));
        let enabled = if managed { super::super::controls::disabled_switch(format!("hf-session-on-{id}").into(), format!("{name}. {}", crate::policy::MANAGED), p) } else { enabled };
        // The switch on the name's line, so what it is for has the whole width below them.
        let title = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(div().flex_1().min_w_0().truncate().text_size(px(15.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(name))
            .child(div().flex_shrink_0().flex().items_center().gap(px(10.)).child(div().text_size(px(12.5)).text_color(p.text_muted).child("Enabled")).child(enabled));
        let header = div()
            .flex()
            .items_start()
            .gap(px(14.))
            .child(badge(protocol.icon(), if on { p.brand } else { p.text_faint }, 40.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(title)
                    .child(div().text_size(px(12.5)).line_height(px(18.)).text_color(p.text_muted).child(session_about(protocol))),
            );
        let mut blocks = vec![];
        if managed {
            blocks.push(note_line("shield", &format!("Your organization doesn't allow {name} sessions. The host's settings for it are kept."), p));
        } else if !on {
            blocks.push(note_line("power", &format!("Switched off: the host has no {name} tab. Its settings are kept for switching it back on."), p));
        } else {
            blocks.push(settings_block("Opening", p, group(p, vec![self.default_row(form, protocol, p, cx)])));
            let address = match form.address.read(cx).value().trim() {
                "" => "the host's address".to_string(),
                address => {
                    let port = form.port.read(cx).value().trim().to_string();
                    format!("{address}:{}", if port.is_empty() { "22".into() } else { port })
                }
            };
            match protocol {
                Protocol::Ssh => blocks.push(settings_block(
                    "Connection",
                    p,
                    self.page_links(
                        format!("Connects to {address}."),
                        form,
                        project,
                        &[FormTab::SignIn, FormTab::JumpHosts, FormTab::Forwards, FormTab::Terminal],
                        p,
                        cx,
                    ),
                )),
                Protocol::Sftp => blocks.push(settings_block(
                    "Connection",
                    p,
                    self.page_links(
                        format!("A connection of its own to {address}, signed in and routed as the terminal is."),
                        form,
                        project,
                        &[FormTab::SignIn, FormTab::JumpHosts],
                        p,
                        cx,
                    ),
                )),
                Protocol::Telnet => {
                    blocks.push(settings_block("Connection", p, self.telnet_connection(form, p)));
                    blocks.push(settings_block("Security", p, warning_note(TELNET_SECURITY, p)));
                }
                Protocol::Ftp => {
                    blocks.push(settings_block("Connection", p, self.ftp_connection(&form.ftp, p, cx)));
                    blocks.push(settings_block("Security", p, group(p, vec![self.ftp_security(&form.ftp, p, cx)])));
                }
                desktop => {
                    if let Some((index, row)) = form.desktops.iter().enumerate().find(|(_, row)| row.protocol == desktop) {
                        blocks.push(settings_block("Connection", p, self.desktop_connection(index, row, p, cx)));
                        blocks.push(settings_block("Security", p, group(p, vec![self.desktop_security(index, row, p, cx)])));
                    }
                }
            }
        }
        // The gap between blocks is the form's other pages' (see the General page).
        div().flex().flex_col().gap(px(22.)).child(header).children(blocks).into_any_element()
    }

    /// Whether a click on the Host opens this kind of Session. Switching it off hands that to
    /// the next one switched on; with no other, it stays on and says why.
    fn default_row(&self, form: &HostForm, protocol: Protocol, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let default = form.opens == protocol;
        let others: Vec<Protocol> = form_sessions(form).into_iter().filter(|p| *p != protocol).collect();
        let only = default && others.is_empty();
        // One line each, of about the same length: flipping the switch doesn't move what is below.
        let hint = match (default, only) {
            (true, true) => "The only session switched on, so a click on the host opens it.".to_string(),
            (true, false) => "A click on the host in the sidebar opens this session.".to_string(),
            _ => format!("A click on the host in the sidebar opens {} now.", form.opens.session_label()),
        };
        let toggle = switch(format!("hf-session-default-{protocol:?}").into(), "Open by default", default, p)
            .when(only, |el| el.opacity(0.5).cursor_default())
            .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                let next = if default { others.first().copied() } else { Some(protocol) };
                if let Some(next) = next {
                    this.change_form_sessions(cx, |form| form.opens = next);
                }
            }));
        setting_row(p, "Open by default", &hint, toggle.into_any_element())
    }

    /// Where a terminal's or files' settings are: a line, then a group with a link to each
    /// page and what it is set to.
    fn page_links(&self, line: String, form: &HostForm, project: Option<&Project>, tabs: &[FormTab], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let count = |n: usize, one: &str, many: &str| match n {
            0 => "None".to_string(),
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let last = tabs.len().saturating_sub(1);
        let links = tabs.iter().enumerate().map(|(i, &tab)| {
            let note = match tab {
                FormTab::SignIn => match form.sign_in {
                    SignIn::Project => "The project's".to_string(),
                    SignIn::Saved => "A saved key or password".to_string(),
                    SignIn::KeyFile => "A key file".to_string(),
                    SignIn::Ask => "Asked when connecting".to_string(),
                },
                FormTab::JumpHosts => {
                    let project = if form.use_project_jumps { project.map_or(0, |pr| pr.jump_hosts.len()) } else { 0 };
                    match project + form.jumps.len() {
                        0 => "Straight to the host".to_string(),
                        n => count(n, "jump host", "jump hosts"),
                    }
                }
                FormTab::Forwards => {
                    let project = if form.use_project_forwards { project.map_or(0, |pr| pr.port_forwards.len()) } else { 0 };
                    count(project + form.forwards.len(), "port forward", "port forwards")
                }
                FormTab::Terminal => {
                    let project = if form.run_project_commands { project.map_or(0, |pr| pr.startup_commands.len()) } else { 0 };
                    match project + form.commands.len() {
                        0 => "Startup commands and output".to_string(),
                        n => count(n, "startup command", "startup commands"),
                    }
                }
                _ => String::new(),
            };
            let label = tab.label();
            // A row of a `group`: its padding and hairline, the whole row the link.
            div()
                .id(SharedString::from(format!("hf-session-link-{label}")))
                .role(gpui::Role::Link)
                .aria_label(format!("{label}: {note}"))
                .tab_index(0)
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .h(px(44.))
                .px(px(18.))
                .flex()
                .items_center()
                .gap(px(12.))
                .when(i < last, |el| el.border_b_1().border_color(p.border))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                    if let Some(form) = this.host_form() {
                        form.tab = tab;
                    }
                    cx.notify();
                }))
                .child(icon_el(tab.icon(), 15., p.text_muted))
                .child(div().flex_shrink_0().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(label))
                .child(div().flex_1().min_w_0().truncate().text_right().text_size(px(12.)).text_color(p.text_muted).child(note))
                .child(icon_el("chevron-right", 14., p.text_faint))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                // A `group`'s card; its corners clip the rows' hover.
                div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.surface).overflow_hidden().flex().flex_col().children(links),
            )
            .child(hint_text(line, p))
            .into_any_element()
    }

    /// Telnet's connection: the port its server listens on.
    fn telnet_connection(&self, form: &HostForm, p: AppPalette) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().w(px(92.)).child(form_field("Port", None, Input::new(&form.telnet_port).into_any_element(), p)))
            .child(hint_text("Sign in at the device's own prompt.".into(), p))
            .into_any_element()
    }

    /// A Remote Desktop's account, port and password.
    fn desktop_connection(&self, index: usize, row: &DesktopRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let protocol = row.protocol;
        let password_hint = match (&row.saved, row.forget_saved) {
            (Some(_), false) => "Saved in your vault. Type a new one to replace it.",
            _ if crate::policy::current().disable_saved_passwords => PASSWORD_ASKED,
            _ => "Asked when connecting, unless you type it here to save it in your vault.",
        };
        let account = div()
            .flex()
            .gap(px(10.))
            .when(protocol == Protocol::Rdp, |el| {
                el.child(div().flex_1().min_w_0().child(form_field("User", None, Input::new(&row.user).into_any_element(), p)))
                    .child(div().flex_1().min_w_0().child(form_field("Domain", None, Input::new(&row.domain).into_any_element(), p)))
            })
            .child(div().w(px(92.)).flex_shrink_0().child(form_field("Port", None, Input::new(&row.port).into_any_element(), p)));
        let password = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(field_label("Password", p))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(saved_password_input(&row.password, p)))
                    .when(row.saved.is_some() && !row.forget_saved, |el| {
                        el.child(button(("hf-desktop-forget", index), "Forget", ButtonKind::Ghost, p).on_click(cx.listener_in(
                            move |this, _: &ClickEvent, _, cx| {
                                this.update_desktop_row(index, |row| row.forget_saved = true);
                                cx.notify();
                            },
                        )))
                    }),
            )
            .child(hint_text(password_hint.into(), p));
        div().flex().flex_col().gap(px(18.)).child(account).child(password).into_any_element()
    }

    /// A Remote Desktop's way there: straight, or through the Host's SSH session.
    fn desktop_security(&self, index: usize, row: &DesktopRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let ssh_hint = match (row.protocol, row.through_ssh) {
            (_, true) => "A tunnel on the host's SSH session to this port on the host itself. The SSH session connects first.",
            (Protocol::Vnc, false) => "Straight to the host's address. VNC sends the desktop unencrypted: prefer the SSH session.",
            (_, false) => "Straight to the host's address.",
        };
        let through_ssh = switch(format!("hf-desktop-ssh-{index}").into(), "Through the host's SSH session", row.through_ssh, p).on_click(
            cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                this.update_desktop_row(index, |row| row.through_ssh = !row.through_ssh);
                cx.notify();
            }),
        );
        setting_row(p, "Through the host's SSH session", ssh_hint, through_ssh.into_any_element())
    }

    /// A Remote Desktop's settings on their own, in its setup dialog.
    pub(super) fn desktop_settings(&self, index: usize, row: &DesktopRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(self.desktop_connection(index, row, p, cx))
            .child(self.desktop_security(index, row, p, cx))
            .into_any_element()
    }
}

/// A caution in a tinted box, drawn as the vault's warning is.
fn warning_note(text: &str, p: AppPalette) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .px(px(10.))
        .py(px(8.))
        .rounded(p.corner(8.))
        .bg(p.warning.opacity(0.1))
        .border_1()
        .border_color(p.warning.opacity(0.3))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(p.text)
        .child(div().flex_shrink_0().pt(px(1.)).child(icon_el("triangle-alert", 13., p.warning)))
        .child(div().flex_1().min_w_0().child(text.to_string()))
        .into_any_element()
}

/// A faint icon and a line of text, as the project form's notes are.
fn note_line(icon: &str, text: &str, p: AppPalette) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .child(div().pt(px(2.)).flex_shrink_0().child(icon_el(icon, 13., p.text_faint)))
        .child(div().flex_1().min_w_0().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(text.to_string()))
        .into_any_element()
}

/// The Sessions page with none in its list: what to do about it.
fn no_sessions(p: AppPalette) -> AnyElement {
    div()
        .pt(px(64.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.))
        .child(badge("layers", p.text_faint, 40.))
        .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("No sessions"))
        .child(
            div()
                .max_w(px(320.))
                .text_center()
                .text_size(px(12.5))
                .line_height(px(18.))
                .text_color(p.text_muted)
                .child("A host needs something to open. Add a session: a terminal, its files, Telnet, FTP or a remote desktop."),
        )
        .into_any_element()
}

/// What Telnet is for, under its name while it is switched off.
const TELNET_ABOUT: &str = "Switches, routers and other devices without SSH. Unencrypted.";

/// What Telnet can't make safe.
const TELNET_SECURITY: &str =
    "Telnet connects straight to the host's address, not through jump hosts, and sends everything unencrypted, passwords included.";

/// The Telnet port typed in the form; `None` when it isn't a port.
pub(super) fn telnet_port(form: &HostForm, cx: &App) -> Option<u16> {
    match form.telnet_port.read(cx).value().trim() {
        "" => Some(Protocol::Telnet.default_port()),
        port => port.parse::<u16>().ok().filter(|p| *p > 0),
    }
}

/// What Telnet is set to, in a line under its name.
fn telnet_summary(form: &HostForm, cx: &App) -> SharedString {
    match telnet_port(form, cx) {
        Some(port) => format!("Port {port} · Unencrypted").into(),
        None => "Port isn't a number from 1 to 65535".into(),
    }
}

/// What a kind of Remote Desktop is for, under its name while it is switched off.
fn desktop_about(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Rdp => "Windows Remote Desktop and xrdp.",
        _ => "Linux desktops and macOS screen sharing.",
    }
}

/// What a switched-on Remote Desktop is set to, in a line under its name: its port, its
/// account, its password and the way there.
fn desktop_summary(row: &DesktopRow, cx: &App) -> SharedString {
    let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
    let port = text(&row.port);
    let mut parts = vec![format!("Port {}", if port.is_empty() { row.protocol.default_port().to_string() } else { port })];
    let (user, domain) = (text(&row.user), text(&row.domain));
    if row.protocol == Protocol::Rdp && !user.is_empty() {
        parts.push(if domain.is_empty() { user } else { format!("{domain}\\{user}") });
    }
    let typed = !row.password.read(cx).value().is_empty();
    let saved = row.saved.is_some() && !row.forget_saved;
    parts.push(if typed || saved { "Password saved" } else { "Password asked" }.into());
    parts.push(if row.through_ssh { "Through SSH" } else { "Direct" }.into());
    parts.join(" · ").into()
}
