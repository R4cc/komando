//! Settings → Security & privacy: where the SSH agent is, the servers Komando trusts, and
//! the usage ping.

use super::*;

/// How many servers a "Forget all" is about, beside its button.
fn counted_servers(count: usize, forget: gpui::Stateful<gpui::Div>, p: AppPalette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().text_size(px(12.)).text_color(p.text_muted).child(crate::ui::widgets::plural(count, "server")))
        .child(forget)
        .into_any_element()
}

impl Workspace {
    /// How many servers may use outdated encryption, and a button to ask about them again. Under
    /// a policy none may, whatever was allowed before.
    fn outdated_ssh_control(&self, allowed: usize, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        if crate::policy::current().disable_outdated_ssh {
            return div().text_size(px(12.)).text_color(p.text_muted).child(crate::policy::MANAGED).into_any_element();
        }
        let forget = crate::ui::widgets::button_enabled("outdated-ssh-forget", "Forget all", ButtonKind::Secondary, allowed > 0, p).on_click(
            cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                if allowed > 0 && !this.prompt_open(cx) {
                    this.w.overlay = Some(Overlay::Confirm {
                        title: "Forget servers with outdated encryption?".into(),
                        body: format!("Komando asks again before connecting to {}.", crate::ui::widgets::plural(allowed, "server")),
                        action: ConfirmAction::ForgetOutdated,
                    });
                    cx.notify();
                }
            }),
        );
        counted_servers(allowed, forget, p)
    }

    pub(super) fn settings_security(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let known_hosts = self.data_dir.join("known_hosts");
        let agent_hint = if cfg!(windows) {
            "Empty uses the OpenSSH agent (where 1Password answers too), then Pageant. Type another agent's pipe, \
             pageant for Pageant only, or none to sign in without one."
        } else {
            "Empty uses SSH_AUTH_SOCK. Type the socket of another agent, such as 1Password, Bitwarden or Secretive, \
             or none to sign in without one."
        };
        let agent_input = self.ssh_agent_input.clone().map(|i| Input::new(&i).font_family(p.mono_family).into_any_element());
        let lines_in = |file: &str| {
            std::fs::read_to_string(self.data_dir.join(file)).map(|text| text.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0)
        };
        let trusted_rdp = lines_in(crate::desktop::trust::FILE);
        let outdated = lines_in(crate::session::outdated::FILE);

        let sign_in = group(p, vec![setting_row(p, "SSH agent", agent_hint, div().w(px(260.)).children(agent_input).into_any_element())]);
        let trusted = group(
            p,
            vec![
                setting_row(
                    p,
                    "Trusted SSH host keys",
                    "To trust a certificate authority's host certificates, add an @cert-authority line here or in ~/.ssh/known_hosts.",
                    button("open-known-hosts", "Show file", ButtonKind::Secondary, p)
                        .on_click(cx.listener_in(move |_, _: &ClickEvent, _, cx| cx.reveal_path(&known_hosts)))
                        .into_any_element(),
                ),
                setting_row(
                    p,
                    "Trusted RDP certificates",
                    "Servers whose certificate no authority vouches for, and you trusted.",
                    counted_servers(
                        trusted_rdp,
                        crate::ui::widgets::button_enabled("rdp-forget-certificates", "Forget all", ButtonKind::Secondary, trusted_rdp > 0, p)
                            .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                                if trusted_rdp > 0 && !this.prompt_open(cx) {
                                    let body = match trusted_rdp {
                                        1 => "Komando asks again before connecting to the 1 server whose certificate you trusted.".to_string(),
                                        n => format!("Komando asks again before connecting to the {n} servers whose certificates you trusted."),
                                    };
                                    this.w.overlay = Some(Overlay::Confirm {
                                        title: "Forget trusted RDP certificates?".into(),
                                        body,
                                        action: ConfirmAction::ForgetCertificates,
                                    });
                                    cx.notify();
                                }
                            })),
                        p,
                    ),
                ),
                setting_row(
                    p,
                    "Outdated SSH encryption",
                    "Komando asks before it connects to a server that supports nothing newer than SHA-1 or CBC, and remembers the ones you allow.",
                    self.outdated_ssh_control(outdated, p, cx),
                ),
            ],
        );
        let privacy = group(
            p,
            vec![setting_row(
                p,
                super::super::onboarding::USAGE_PING_LABEL,
                &format!("{} {}", super::super::onboarding::USAGE_PING_HINT, super::super::onboarding::USAGE_PING_LEFT_OUT),
                Self::managed_switch(
                    crate::policy::current().disable_usage_statistics,
                    "usage-ping",
                    super::super::onboarding::USAGE_PING_LABEL,
                    self.settings.usage_ping && !crate::policy::current().disable_usage_statistics,
                    p,
                    cx,
                    |s, on| s.usage_ping = on,
                    Self::save_settings_and_notify,
                ),
            )],
        );

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Signing in", p, sign_in))
            .child(settings_block("Trusted servers", p, trusted))
            .child(settings_block("Privacy", p, privacy))
            .into_any_element()
    }
}
