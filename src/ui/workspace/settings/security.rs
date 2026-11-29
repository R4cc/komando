//! Settings → Security: the vault and auto-lock, saved credentials, trusted server keys and
//! command history.

use super::*;

/// Idle time before the vault locks, in minutes; 0 keeps it unlocked until Komando closes.
const AUTO_LOCK_CHOICES: [(u32, &str); 8] = [
    (5, "5 min"),
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 h"),
    (8 * 60, "8 h"),
    (24 * 60, "1 day"),
    (7 * 24 * 60, "7 days"),
    (0, "Until restart"),
];

/// An auto-lock time as the Security settings name it ("15 min", "1 h").
pub(in crate::ui::workspace) fn auto_lock_label(minutes: u32) -> String {
    match AUTO_LOCK_CHOICES.iter().find(|(m, _)| *m == minutes) {
        Some((_, label)) => label.to_string(),
        None if minutes.is_multiple_of(60) => format!("{} h", minutes / 60),
        None => format!("{minutes} min"),
    }
}

impl Workspace {
    /// Save a new lock-after time, and keep a remembered unlock in step with it.
    pub(in crate::ui::workspace) fn save_auto_lock(&mut self, cx: &mut Context<Self>) {
        self.save_settings(cx);
        self.sync_remembered_unlock_with_notice(cx);
        cx.notify();
    }

    pub(super) fn settings_security(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let minutes = self.settings.auto_lock_minutes;
        let auto_lock =
            Self::setting_choice("auto-lock", &AUTO_LOCK_CHOICES, minutes, p, cx, |s, minutes| s.auto_lock_minutes = minutes, Self::save_auto_lock);
        let (state, action) = if self.vault.is_some() {
            (
                "Unlocked.",
                button("vault-lock", "Lock now", ButtonKind::Secondary, p)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.lock_vault(cx)))
                    .into_any_element(),
            )
        } else {
            (
                "Locked.",
                button("vault-unlock", "Unlock", ButtonKind::Primary, p)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.show_unlock("Unlock to connect with your saved passwords and keys and see them here.", window, cx)))
                    .into_any_element(),
            )
        };
        let saved = self.vault.as_ref().map(|v| v.list().count());
        let known_hosts = self.data_dir.join("known_hosts");
        let agent_hint = if cfg!(windows) {
            "Empty uses the OpenSSH agent (where 1Password answers too), then Pageant. Type another agent's pipe, \
             pageant for Pageant only, or none to sign in without one."
        } else {
            "Empty uses SSH_AUTH_SOCK. Type the socket of another agent, such as 1Password, Bitwarden or Secretive, \
             or none to sign in without one."
        };
        let agent_input = self.ssh_agent_input.clone().map(|i| Input::new(&i).font_family(p.mono_family).into_any_element());
        let history = self.settings.command_history;
        let history_hosts = crate::history::hosts_with_history(&self.data_dir);
        group(
            p,
            vec![
                setting_row(p, "Vault", state, action),
                setting_row_below(
                    p,
                    "Auto-lock",
                    "Locking doesn't close open sessions.",
                    auto_lock,
                ),
                setting_row(
                    p,
                    "Saved credentials",
                    &saved.map(|n| crate::ui::widgets::plural(n, "item")).unwrap_or_else(|| "Locked.".into()),
                    button("open-vault-page", "Show", ButtonKind::Secondary, p)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_settings(SettingsSection::Vault, window, cx)))
                        .into_any_element(),
                ),
                setting_row(p, "SSH agent", agent_hint, div().w(px(260.)).children(agent_input).into_any_element()),
                setting_row_below(
                    p,
                    "Programs on hosts may copy to the clipboard",
                    "When a program such as tmux or vim copies text over SSH (OSC 52). A host can set its own in its \
                     Terminal settings. Programs in local shells always may.",
                    {
                        use crate::model::RemoteClipboard;
                        const CHOICES: [(RemoteClipboard, &str); 3] =
                            [(RemoteClipboard::Ask, "Ask"), (RemoteClipboard::Allow, "Allow"), (RemoteClipboard::Never, "Never")];
                        Self::setting_choice(
                            "remote-clipboard",
                            &CHOICES,
                            self.settings.remote_clipboard,
                            p,
                            cx,
                            |s, choice| s.remote_clipboard = choice,
                            |this, cx| {
                                this.save_settings(cx);
                                this.refresh_session_clipboard(cx);
                                cx.notify();
                            },
                        )
                    },
                ),
                setting_row(
                    p,
                    "Trusted server keys",
                    "To trust a certificate authority's host certificates, add an @cert-authority line here or in ~/.ssh/known_hosts.",
                    button("open-known-hosts", "Show file", ButtonKind::Secondary, p)
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.reveal_path(&known_hosts)))
                        .into_any_element(),
                ),
                setting_row(
                    p,
                    "Command history",
                    "Kept per host on this PC. Right-click a host to see it. Commands typed after a space are skipped.",
                    Self::setting_switch("command-history", "Command history", history, p, cx, |s, on| s.command_history = on, Self::apply_terminal_settings),
                ),
                setting_row(
                    p,
                    "Saved command history",
                    match history_hosts {
                        0 => "None.",
                        1 => "1 host, in plain text like a shell's history.",
                        _ => "Plain text, like a shell's history.",
                    },
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .when(history_hosts > 1, |el| {
                            el.child(div().text_size(px(13.)).text_color(p.text_muted).child(format!("{history_hosts} hosts")))
                        })
                        .child(
                            button("delete-all-history", "Delete all", ButtonKind::Secondary, p)
                                .when(history_hosts == 0, |el| el.opacity(0.5))
                                .when(history_hosts > 0, |el| {
                                    el.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.confirm_delete_all_history(cx)))
                                }),
                        )
                        .into_any_element(),
                ),
            ],
        )
    }
}
