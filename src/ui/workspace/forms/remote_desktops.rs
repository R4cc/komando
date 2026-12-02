//! The host form's Sessions page: its terminal, files and Telnet switched on or off, its FTP
//! server and remote desktop cards (RDP and VNC), and which of them a click on the Host opens.

use super::*;
use super::ftp_server::{FTP_ABOUT, ftp_summary, read_ftp_row};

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
    /// Its settings are unfolded in the Sessions page.
    pub(super) open: bool,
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

/// The kinds of Session switched on in the host form, in tab order.
fn form_sessions(form: &HostForm) -> Vec<Protocol> {
    Protocol::ALL
        .into_iter()
        .filter(|protocol| match protocol {
            Protocol::Ssh => form.terminal,
            Protocol::Sftp => form.files,
            Protocol::Telnet => form.telnet,
            Protocol::Ftp => form.ftp.on,
            desktop => form.desktops.iter().any(|row| row.protocol == *desktop && row.on),
        })
        .collect()
}

/// A Host can't open with a Session it no longer has: the first one left instead.
fn keep_default_offered(form: &mut HostForm) {
    let offered = form_sessions(form);
    if !offered.contains(&form.opens) {
        form.opens = offered.first().copied().unwrap_or(Protocol::Ssh);
    }
}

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
                let sub = cx.subscribe_in(&field, window, |this, _, event: &InputEvent, window, cx| {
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
            open: false,
            viewer: desktop.map(|d| d.viewer).unwrap_or_default(),
        }
    }

    fn update_desktop_row(&mut self, index: usize, change: impl FnOnce(&mut DesktopRow)) {
        if let Some(form) = self.host_form() {
            change(&mut form.desktops[index]);
            form.error = None;
            keep_default_offered(form);
        }
    }

    /// Switch the Host's terminal (`Protocol::Ssh`), files, Telnet or FTP on or off in the form.
    fn toggle_form_session(&mut self, protocol: Protocol) {
        if let Some(form) = self.host_form() {
            match protocol {
                Protocol::Ssh => form.terminal = !form.terminal,
                Protocol::Ftp => {
                    form.ftp.on = !form.ftp.on;
                    form.ftp.open = form.ftp.on;
                }
                Protocol::Telnet => {
                    form.telnet = !form.telnet;
                    // Switched on: its port, to check. Off: nothing to show.
                    form.telnet_open = form.telnet;
                }
                _ => form.files = !form.files,
            }
            form.error = None;
            keep_default_offered(form);
        }
    }

    /// The Sessions page: which kind of Session a click on the Host opens, then one row per
    /// kind it can offer. Each row is switched on or off on its own; one with settings of its
    /// own (a Remote Desktop) folds them out below it, so the list stays short as kinds are
    /// added.
    pub(super) fn host_sessions_pane(&self, form: &HostForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let terminal = Self::session_row(
            Protocol::Ssh,
            form.terminal,
            "A shell over SSH, with its startup commands and port forwards.".into(),
            None,
            p,
            cx,
            |this| this.toggle_form_session(Protocol::Ssh),
        );
        let files = Self::session_row(
            Protocol::Sftp,
            form.files,
            "Its files over SFTP, on a connection of their own. Also for servers that allow SFTP only.".into(),
            None,
            p,
            cx,
            |this| this.toggle_form_session(Protocol::Sftp),
        );
        let telnet_open = form.telnet && (form.telnet_open || (form.error.is_some() && telnet_port(form, cx).is_none()));
        let telnet = Self::session_row(
            Protocol::Telnet,
            form.telnet,
            if form.telnet { telnet_summary(form, cx) } else { TELNET_ABOUT.into() },
            Some(Fold {
                open: telnet_open,
                body: telnet_open.then(|| self.telnet_settings(form, p)),
                toggle: Box::new(|this| {
                    if let Some(form) = this.host_form() {
                        form.telnet_open = !form.telnet_open;
                    }
                }),
            }),
            p,
            cx,
            |this| this.toggle_form_session(Protocol::Telnet),
        );
        let ftp_open = form.ftp.on && (form.ftp.open || (form.error.is_some() && read_ftp_row(&form.ftp, cx).is_err()));
        let ftp = Self::session_row(
            Protocol::Ftp,
            form.ftp.on,
            if form.ftp.on { ftp_summary(&form.ftp, cx) } else { FTP_ABOUT.into() },
            Some(Fold {
                open: ftp_open,
                body: ftp_open.then(|| self.ftp_settings(&form.ftp, p, cx)),
                toggle: Box::new(|this| this.update_ftp_row(|row| row.open = !row.open)),
            }),
            p,
            cx,
            |this| this.toggle_form_session(Protocol::Ftp),
        );
        let desktops = form.desktops.iter().enumerate().map(|(index, row)| {
            // Unfolded while it can't be saved as it is, so what needs fixing is in sight.
            let open = row.on && (row.open || (form.error.is_some() && read_desktop_row(row, cx).is_err()));
            let line = if row.on { desktop_summary(row, cx) } else { desktop_about(row.protocol).into() };
            let body = (row.on && open).then(|| self.desktop_settings(index, row, p, cx));
            Self::session_row(
                row.protocol,
                row.on,
                line,
                Some(Fold { open, body, toggle: Box::new(move |this| this.update_desktop_row(index, |row| row.open = !row.open)) }),
                p,
                cx,
                move |this| {
                    this.update_desktop_row(index, |row| {
                        row.on = !row.on;
                        // Switched on: its settings, to fill in. Off: nothing to show.
                        row.open = row.on;
                    })
                },
            )
        });
        let list = group(p, [terminal, files, telnet, ftp].into_iter().chain(desktops).collect());
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(group(p, vec![self.opens_with_row(form, p, cx)]))
            .child(settings_block("Session types", p, list))
            .into_any_element()
    }

    /// Which kind of Session a click on the Host opens, picked from those switched on.
    fn opens_with_row(&self, form: &HostForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use gpui_component::Disableable as _;
        use gpui_component::button::Button;
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let offered = form_sessions(form);
        if offered.is_empty() {
            let warning = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .text_size(px(12.5))
                .text_color(p.warning)
                .child(icon_el("triangle-alert", 15., p.warning))
                .child("Switch on at least one session type below: a host needs something to open.");
            return warning.into_any_element();
        }
        let opens = form.opens;
        let ws = cx.entity().downgrade();
        let picker = Button::new("hf-opens")
            .min_w(px(150.))
            .accessibility_label(format!("Opens with: {}", opens.session_label()))
            .bg(p.popover)
            .text_color(p.popover_text)
            .border_color(p.input)
            // Only one switched on: nothing to choose, but it says what opens.
            .disabled(offered.len() < 2)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon_el(opens.icon(), 14., p.text_muted))
                    .child(opens.session_label()),
            )
            .dropdown_caret(offered.len() > 1)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(180.));
                for protocol in offered.iter().copied() {
                    let ws = ws.clone();
                    let item = PopupMenuItem::new(protocol.session_label()).checked(protocol == opens).on_click(move |_, _, cx| {
                        let _ = ws.update(cx, |this, cx| {
                            if let Some(form) = this.host_form() {
                                form.opens = protocol;
                            }
                            cx.notify();
                        });
                    });
                    menu = menu.item(item);
                }
                menu
            });
        setting_row(
            p,
            "Opens with",
            "What a click on the host in the sidebar shows. The other types are tabs beside it.",
            picker.into_any_element(),
        )
    }

    /// One kind of Session in the Sessions page: its icon, name and a line about it (or what
    /// it is set to), its switch, and for a kind with settings of its own a fold to show them.
    fn session_row(
        protocol: Protocol,
        on: bool,
        line: SharedString,
        fold: Option<Fold>,
        p: AppPalette,
        cx: &mut Context<Self>,
        flip: impl Fn(&mut Workspace) + 'static,
    ) -> AnyElement {
        let name = protocol.session_label();
        let id = format!("{protocol:?}");
        let toggle = switch(format!("hf-session-{id}").into(), format!("Offer {name}"), on, p).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                flip(this);
                cx.notify();
            },
        ));
        // On: the icon in the brand's tint, as the tab it becomes. Off: faint.
        let tile = badge(protocol.icon(), if on { p.brand } else { p.text_faint }, 32.);
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(name))
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(line));
        let group_id = SharedString::from(format!("hf-session-head-{id}"));
        let (open, body, unfold) = match fold {
            Some(Fold { open, body, toggle }) => (open, body, Some(toggle)),
            None => (false, None, None),
        };
        // Name and line: a click unfolds a switched-on kind's settings.
        let head = div()
            .id(group_id.clone())
            .group(group_id.clone())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(tile)
            .child(text)
            .when_some(unfold.filter(|_| on), |el, unfold| {
                el.role(gpui::Role::Button)
                    .aria_label(SharedString::from(format!("{name} settings")))
                    .aria_expanded(open)
                    .tab_index(0)
                    .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        unfold(this);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(p.corner(6.))
                            .group_hover(group_id.clone(), |s| s.bg(p.hover))
                            .child(icon_el(if open { "chevron-down" } else { "chevron-right" }, 14., p.text_muted)),
                    )
            });
        div()
            .flex()
            .flex_col()
            .child(div().flex().items_center().gap(px(16.)).child(head).child(toggle))
            // Its settings, lined up with its name under a rule of their own.
            .when_some(body, |el, body| el.child(div().mt(px(14.)).ml(px(44.)).pt(px(16.)).border_t_1().border_color(p.border).child(body)))
            .into_any_element()
    }

    /// Telnet's settings under its row: the port its server listens on.
    fn telnet_settings(&self, form: &HostForm, p: AppPalette) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().w(px(92.)).child(form_field("Port", None, Input::new(&form.telnet_port).into_any_element(), p)))
            .child(hint_text(TELNET_HINT.into(), p))
            .into_any_element()
    }

    /// A Remote Desktop's settings: the account and port, the password, and the way there.
    /// In the Sessions page under its row, and on their own in its setup dialog.
    pub(super) fn desktop_settings(&self, index: usize, row: &DesktopRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let protocol = row.protocol;
        let password_hint = match (&row.saved, row.forget_saved) {
            (Some(_), false) => "Saved in your vault. Type a new one to replace it.",
            _ => "Asked when connecting, unless you type it here to save it in your vault.",
        };
        let ssh_hint = match (protocol, row.through_ssh) {
            (_, true) => "A tunnel on the host's SSH session to this port on the host itself. The SSH session connects first.",
            (Protocol::Vnc, false) => "Straight to the host's address. VNC sends the desktop unencrypted: prefer the SSH session.",
            (_, false) => "Straight to the host's address.",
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
                    .child(div().flex_1().min_w_0().child(crate::ui::widgets::password_input(&row.password, p)))
                    .when(row.saved.is_some() && !row.forget_saved, |el| {
                        el.child(button(("hf-desktop-forget", index), "Forget", ButtonKind::Ghost, p).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.update_desktop_row(index, |row| row.forget_saved = true);
                                cx.notify();
                            },
                        )))
                    }),
            )
            .child(hint_text(password_hint.into(), p));
        let through_ssh = switch(format!("hf-desktop-ssh-{index}").into(), "Through the host's SSH session", row.through_ssh, p).on_click(
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.update_desktop_row(index, |row| row.through_ssh = !row.through_ssh);
                cx.notify();
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(account)
            .child(password)
            .child(setting_row(p, "Through the host's SSH session", ssh_hint, through_ssh.into_any_element()))
            .into_any_element()
    }
}

/// A Sessions page row's settings that fold out under it: whether they are, the settings when
/// they are, and what folds or unfolds them.
struct Fold {
    open: bool,
    body: Option<AnyElement>,
    toggle: Box<dyn Fn(&mut Workspace)>,
}

/// What Telnet is for, under its name while it is switched off.
const TELNET_ABOUT: &str = "Switches, routers and other devices without SSH. Unencrypted.";

/// What the Telnet settings say about signing in and the way there.
const TELNET_HINT: &str =
    "Sign in at the device's own prompt. Telnet connects straight to the host's address, not through jump hosts, and sends everything unencrypted, passwords included.";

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
