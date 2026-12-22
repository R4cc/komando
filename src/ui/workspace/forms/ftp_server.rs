//! The host form's FTP session (ADR 0023): the port its FTP server listens on, the account and
//! password it signs in with, and whether TLS is required.

use super::*;
use crate::model::FtpServer;

/// The Host's FTP server in the host form.
pub(in crate::ui::workspace) struct FtpRow {
    pub(super) on: bool,
    pub(super) port: Entity<InputState>,
    pub(super) user: Entity<InputState>,
    /// A new password, saved to the Vault with the form.
    pub(super) password: Entity<InputState>,
    /// The Credential it had when the form opened, kept unless replaced or forgotten.
    pub(super) saved: Option<CredentialId>,
    pub(super) forget_saved: bool,
    pub(super) tls: bool,
}

/// The FTP server read from the host form, with a new password to put in the Vault.
pub(super) fn read_ftp_row(row: &FtpRow, cx: &App) -> Result<(FtpServer, Option<String>), String> {
    let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
    let port = match text(&row.port) {
        port if port.is_empty() => Protocol::Ftp.default_port(),
        port => port.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| "The FTP port is a number from 1 to 65535.".to_string())?,
    };
    let password = row.password.read(cx).value().to_string();
    let server = FtpServer {
        port,
        user: Some(text(&row.user)).filter(|u| !u.is_empty()),
        credential: row.saved.clone().filter(|_| !row.forget_saved),
        tls: row.tls,
    };
    Ok((server, (!password.is_empty()).then_some(password)))
}

/// What FTP is for, under its name while it is switched off.
pub(super) const FTP_ABOUT: &str = "Files on NAS boxes, web hosting and devices without SSH, over FTPS or FTP.";

/// What a switched-on FTP server is set to, in a line under its name.
pub(super) fn ftp_summary(row: &FtpRow, cx: &App) -> SharedString {
    let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
    let port = text(&row.port);
    let mut parts = vec![format!("Port {}", if port.is_empty() { Protocol::Ftp.default_port().to_string() } else { port })];
    let user = text(&row.user);
    if !user.is_empty() {
        parts.push(user);
    }
    let typed = !row.password.read(cx).value().is_empty();
    let saved = row.saved.is_some() && !row.forget_saved;
    parts.push(if typed || saved { "Password saved" } else { "Password asked" }.into());
    parts.push(if row.tls { "TLS" } else { "Unencrypted" }.into());
    parts.join(" · ").into()
}

impl Workspace {
    pub(super) fn ftp_row(&mut self, on: bool, server: &FtpServer, window: &mut Window, cx: &mut Context<Self>) -> FtpRow {
        let default = Protocol::Ftp.default_port().to_string();
        let port = Some(server.port).filter(|p| *p != Protocol::Ftp.default_port()).map(|p| p.to_string()).unwrap_or_default();
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let sub = cx.subscribe_entered(&password, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_form(window, cx);
            }
        });
        self._subscriptions.push(sub);
        FtpRow {
            on,
            port: self.form_input(&default, &port, window, cx),
            user: self.form_input("Asked when connecting", server.user.as_deref().unwrap_or(""), window, cx),
            password,
            saved: server.credential.clone(),
            forget_saved: false,
            tls: server.tls,
        }
    }

    pub(super) fn update_ftp_row(&mut self, change: impl FnOnce(&mut FtpRow)) {
        if let Some(form) = self.host_form() {
            change(&mut form.ftp);
            form.error = None;
        }
    }

    /// FTP's account and port, and the password.
    pub(super) fn ftp_connection(&self, row: &FtpRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let password_hint = match (&row.saved, row.forget_saved) {
            (Some(_), false) => "Saved in your vault. Type a new one to replace it.",
            _ if crate::policy::current().disable_saved_passwords => PASSWORD_ASKED,
            _ => "Asked when connecting, unless you type it here to save it in your vault. Anonymous needs none.",
        };
        let account = div()
            .flex()
            .gap(px(10.))
            .child(div().flex_1().min_w_0().child(form_field("User", None, Input::new(&row.user).into_any_element(), p)))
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
                        el.child(button("hf-ftp-forget", "Forget", ButtonKind::Ghost, p).on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| {
                            this.update_ftp_row(|row| row.forget_saved = true);
                            cx.notify();
                        })))
                    }),
            )
            .child(hint_text(password_hint.into(), p));
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(account)
            .child(password)
            .child(hint_text("FTP connects straight to the host's address, not through jump hosts.".into(), p))
            .into_any_element()
    }

    /// Whether FTP requires TLS.
    pub(super) fn ftp_security(&self, row: &FtpRow, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let tls_hint = if row.tls {
            "Encrypted, and the server's certificate checked. A server without TLS is refused."
        } else {
            "Plain FTP: the password and the files cross the network unencrypted. Only for servers without TLS."
        };
        let tls = switch("hf-ftp-tls".into(), "Require TLS", row.tls, p).on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| {
            this.update_ftp_row(|row| row.tls = !row.tls);
            cx.notify();
        }));
        setting_row(p, "Require TLS", tls_hint, tls.into_any_element())
    }
}
