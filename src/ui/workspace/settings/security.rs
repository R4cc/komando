//! Settings → Security & privacy: where the SSH agent is, the servers Komando trusts, and
//! the usage ping.

use super::*;

impl Workspace {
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
        let trusted_rdp = std::fs::read_to_string(self.data_dir.join(crate::desktop::trust::FILE))
            .map(|text| text.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(0);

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
                    &match trusted_rdp {
                        0 => "None yet.".to_string(),
                        1 => "1 server.".to_string(),
                        n => format!("{n} servers."),
                    },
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
                        }))
                        .into_any_element(),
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
