//! The host form's Sessions page: its terminal and files switched on or off, its remote
//! desktop cards (RDP and VNC), and which of them a click on the Host opens.

use super::*;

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

/// The kinds of Session switched on in the host form, in tab order.
fn form_sessions(form: &HostForm) -> Vec<Protocol> {
    Protocol::ALL
        .into_iter()
        .filter(|protocol| match protocol {
            Protocol::Ssh => form.terminal,
            Protocol::Sftp => form.files,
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

    /// Switch the Host's terminal (`Protocol::Ssh`) or files on or off in the form.
    fn toggle_form_session(&mut self, protocol: Protocol) {
        if let Some(form) = self.host_form() {
            match protocol {
                Protocol::Ssh => form.terminal = !form.terminal,
                _ => form.files = !form.files,
            }
            form.error = None;
            keep_default_offered(form);
        }
    }

    pub(super) fn host_sessions_pane(&self, form: &HostForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let ssh_card = |protocol: Protocol, on: bool, about: &'static str| {
            let name = protocol.session_label();
            let toggle = switch(format!("hf-session-{protocol:?}").into(), name, on, p).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle_form_session(protocol);
                cx.notify();
            }));
            group(p, vec![setting_row(p, name, about, toggle.into_any_element())])
        };
        let terminal = ssh_card(Protocol::Ssh, form.terminal, "A shell over SSH, with its startup commands and port forwards.");
        let files = ssh_card(Protocol::Sftp, form.files, "Its files over SFTP, on a connection of their own: also for servers that allow SFTP only.");
        let cards = form.desktops.iter().enumerate().map(|(i, row)| self.desktop_card(i, row, p, cx)).collect::<Vec<_>>();
        let offered = form_sessions(form);
        let opens = if offered.len() < 2 {
            hint_text("Each session switched on is a tab of the host's. With more than one, choose which a click on the host opens.".into(), p)
        } else {
            let labels: Vec<(&'static str, bool)> = offered.iter().map(|protocol| (protocol.session_label(), *protocol == form.opens)).collect();
            let choice = segmented("hf-opens", &labels, p, cx, move |this, i, _, cx| {
                if let Some(form) = this.host_form() {
                    form.opens = offered[i];
                }
                cx.notify();
            });
            group(p, vec![setting_row(p, "A click on the host opens", "The others are tabs beside it, and in its right-click and ⋯ menu.", choice)])
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(terminal)
            .child(files)
            .children(cards)
            .child(div().pt(px(6.)).child(opens))
            .into_any_element()
    }

    /// A Remote Desktop's card: switched on or off in its first row, its settings below.
    pub(super) fn desktop_card(&self, index: usize, row: &DesktopRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let protocol = row.protocol;
        let (name, about) = match protocol {
            Protocol::Rdp => ("RDP", "Windows Remote Desktop, xrdp"),
            _ => ("VNC", "Linux desktops, macOS screen sharing"),
        };
        let toggle = switch(format!("hf-desktop-{index}").into(), format!("Remote desktop over {name}"), row.on, p).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.update_desktop_row(index, |row| row.on = !row.on);
                cx.notify();
            },
        ));
        let mut rows = vec![setting_row(p, name, about, toggle.into_any_element())];
        if !row.on {
            return group(p, rows);
        }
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
        rows.push(div().flex().flex_col().gap(px(14.)).child(account).child(password).into_any_element());
        rows.push(setting_row(p, "Through the host's SSH session", ssh_hint, through_ssh.into_any_element()));
        group(p, rows)
    }
}
