//! Settings → Vault: whether the Vault is locked and when it locks by itself, then every
//! saved password and key, what signs in with it, and ways to see, copy or delete it (shown
//! only while the Vault is unlocked).

use super::settings::{group, setting_row, setting_row_below, settings_block};
use super::*;
use crate::model::CredentialId;
use crate::ui::desktop_view::CopiedSecret;
use crate::vault::Secret;

/// A copied secret is taken off the clipboard after this, if it is still there.
const CLIPBOARD_CLEAR: Duration = Duration::from_secs(30);

/// Idle time before the vault locks, in minutes; 0 keeps it unlocked until Komando closes.
const AUTO_LOCK_CHOICES: [(u32, &str); 8] = [
    (crate::model::SHORTEST_AUTO_LOCK, "5 min"),
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 h"),
    (8 * 60, "8 h"),
    (24 * 60, "1 day"),
    (7 * 24 * 60, "7 days"),
    (0, "Until restart"),
];

impl Workspace {
    /// Save a new lock-after time, and keep a remembered unlock in step with it.
    pub(super) fn save_auto_lock(&mut self, cx: &mut Context<Self>) {
        self.save_settings(cx);
        self.sync_remembered_unlock_with_notice(cx);
        cx.notify();
    }

    pub(super) fn settings_vault(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(self.vault_lock_settings(p, cx))
            .child(self.vault_items(p, cx))
            .into_any_element()
    }

    /// The Vault's state with the one action it offers (lock, unlock or set up), and auto-lock.
    fn vault_lock_settings(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (state, action) = if self.vault.is_some() {
            (
                "Unlocked.",
                button("vault-lock", "Lock now", ButtonKind::Secondary, p)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.lock_vault(cx)))
                    .into_any_element(),
            )
        } else if self.vault_exists {
            (
                "Locked.",
                button("vault-unlock", "Unlock", ButtonKind::Primary, p)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_unlock("Unlock to connect with your saved passwords and keys and see them here.", window, cx)
                    }))
                    .into_any_element(),
            )
        } else {
            (
                "Not set up yet.",
                button("vault-set-up", "Set up", ButtonKind::Secondary, p)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_unlock("Choose a master password to keep passwords and keys in the vault.", window, cx)
                    }))
                    .into_any_element(),
            )
        };
        let minutes = self.settings.auto_lock_minutes;
        let auto_lock =
            Self::setting_choice("auto-lock", &AUTO_LOCK_CHOICES, minutes, p, cx, |s, minutes| s.auto_lock_minutes = minutes, Self::save_auto_lock);
        group(
            p,
            vec![
                setting_row(p, "Vault", state, action),
                setting_row_below(
                    p,
                    "Lock the vault after",
                    "How long the vault stays unlocked without use. Open sessions stay connected when it locks.",
                    auto_lock,
                ),
            ],
        )
    }

    /// The saved passwords and keys, grouped by the Projects that use them.
    fn vault_items(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let Some(vault) = &self.vault else {
            return if self.vault_exists {
                vault_message("lock", "The vault is locked", "Unlock it with your master password to see what's saved.", None, p)
            } else {
                nothing_saved(p)
            };
        };
        let mut items: Vec<_> = vault.list().collect();
        if items.is_empty() {
            return nothing_saved(p);
        }
        items.sort_by_cached_key(|(_, c)| c.label.to_lowercase());

        let mut sections = Vec::new();
        let mut grouped = HashSet::new();
        for project in &self.library.projects {
            let rows: Vec<_> = self
                .library
                .project_credentials(project)
                .into_iter()
                .filter_map(|id| {
                    let credential = vault.get(id)?;
                    grouped.insert(id.as_str());
                    let shown = self.vault_revealed.contains(id);
                    let uses = self.library.credential_uses(id);
                    Some(credential_row(
                        id,
                        &credential.label,
                        &credential.secret,
                        &uses,
                        shown,
                        p,
                        cx,
                    ))
                })
                .collect();
            if !rows.is_empty() {
                // Scope row/action ids: a shared Credential can appear in several Projects.
                sections.push(
                    div()
                        .id(SharedString::from(format!("vault-project-{}", project.id)))
                        .child(settings_block(&project.name, p, group(p, rows)))
                        .into_any_element(),
                );
            }
        }
        let other_rows: Vec<_> = items
            .into_iter()
            .filter(|(id, _)| !grouped.contains(id.as_str()))
            .map(|(id, credential)| {
                let shown = self.vault_revealed.contains(id);
                let uses = self.library.credential_uses(id);
                credential_row(
                    id,
                    &credential.label,
                    &credential.secret,
                    &uses,
                    shown,
                    p,
                    cx,
                )
            })
            .collect();
        if !other_rows.is_empty() {
            sections.push(settings_block("Other saved items", p, group(p, other_rows)));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    // As tall as "Hide all", so the list doesn't move when it appears.
                    .h(px(32.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .text_color(p.text_muted)
                            .child(crate::ui::widgets::plural(vault.list().count(), "saved item")),
                    )
                    .when(!self.vault_revealed.is_empty(), |el| {
                        el.child(
                            button("vault-hide-all", "Hide all", ButtonKind::Ghost, p).on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.vault_revealed.clear();
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
            .children(sections)
            .into_any_element()
    }

    fn toggle_revealed(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.vault_revealed.remove(id) {
            self.vault_revealed.insert(id.to_string());
        }
        cx.notify();
    }

    /// Copy a password, or a key's text, and take it off the clipboard again shortly after
    /// unless something else was copied since.
    fn copy_secret(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(credential) = self.vault.as_ref().and_then(|v| v.get(id)) else { return };
        let (text, what) = match &credential.secret {
            Secret::Password { password } => (password.clone(), "Password"),
            Secret::PrivateKey { key, .. } => (key.clone(), "Key"),
        };
        // Marked secret: Windows keeps it out of Clipboard History and cloud sync, where the
        // 30 seconds below wouldn't reach it.
        cx.write_to_clipboard(gpui::ClipboardItem::new_string_with_metadata(text.clone(), "komando:secret".into()));
        // Remote desktops share it only when asked.
        CopiedSecret::copied(&text, if what == "Password" { "password" } else { "key" }, cx);
        self.show_toast(format!("{what} copied. It's cleared from the clipboard in 30 seconds."), cx);
        let text = zeroize::Zeroizing::new(text);
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(CLIPBOARD_CLEAR).await;
            cx.update(|cx| {
                if cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|now| now == *text) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
                }
                CopiedSecret::cleared(&text, cx);
            });
        })
        .detach();
    }

    fn confirm_delete_credential(&mut self, id: CredentialId, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        let Some(credential) = self.vault.as_ref().and_then(|v| v.get(&id)) else { return };
        let what = match credential.secret {
            Secret::Password { .. } => "password",
            Secret::PrivateKey { .. } => "key",
        };
        let uses = self.library.credential_uses(&id);
        let body = match uses.as_slice() {
            [] => format!("Nothing signs in with this {what}. This can't be undone."),
            [one] => format!("{one} will ask for a password when connecting instead. This can't be undone."),
            [first, rest @ ..] => format!(
                "{first} and {} will ask for a password when connecting instead. This can't be undone.",
                crate::ui::widgets::plural(rest.len(), "other")
            ),
        };
        self.overlay = Some(Overlay::Confirm {
            title: format!("Delete “{}”?", credential.label),
            body,
            action: ConfirmAction::DeleteCredential(id),
        });
        cx.notify();
    }

    /// Delete a Credential: first what points at it, then the Credential itself. The other way
    /// round, a Library that couldn't be saved would keep pointing at a Credential that is
    /// gone, and saving a new password for those Hosts would fail.
    pub(super) fn delete_credential(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.vault.is_none() {
            self.show_toast("The vault was locked, so nothing was deleted.", cx);
            return;
        }
        let mut library = self.library.clone();
        if library.forget_credential(id) {
            if let Err(err) = self.save_library(&library) {
                self.show_toast(format!("Couldn't delete: your hosts couldn't be updated: {err:#}"), cx);
                return;
            }
            self.library = library;
        }
        // Nothing uses it any more, so a Credential left behind is only an unused one.
        if let Some(vault) = self.vault.as_mut()
            && let Err(err) = vault.remove(id)
        {
            self.show_toast(format!("Couldn't delete: {err:#}"), cx);
            cx.notify();
            return;
        }
        self.vault_revealed.remove(id);
        self.show_toast("Deleted from the vault.", cx);
        cx.notify();
    }
}

fn credential_row(
    id: &CredentialId,
    label: &str,
    secret: &Secret,
    uses: &[String],
    shown: bool,
    p: AppPalette,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let (icon, kind, noun) = match secret {
        Secret::Password { .. } => ("key-round", "Password", "password"),
        Secret::PrivateKey { .. } => ("file-key", "Private key", "key"),
    };
    let detail = if uses.is_empty() { format!("{kind} · Not used") } else { format!("{kind} · {}", uses.join(", ")) };
    let (show_id, copy_id, delete_id) = (id.clone(), id.clone(), id.clone());
    let tile = div()
        .size(px(32.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(p.corner(8.))
        .bg(p.muted)
        .child(icon_el(icon, 16., p.text_muted));
    let text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).truncate().child(label.to_string()))
        .child(div().text_size(px(12.)).text_color(p.text_faint).truncate().child(detail));
    let actions = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(2.))
        .child(
            icon_button(SharedString::from(format!("vault-show-{id}")), if shown { "eye-off" } else { "eye" }, p)
                .aria_label(if shown { format!("Hide {noun}: {label}") } else { format!("Show {noun}: {label}") })
                .tooltip(move |window, cx| Tooltip::new(if shown { "Hide" } else { "Show" }).build(window, cx))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_revealed(&show_id, cx))),
        )
        .child(
            icon_button(SharedString::from(format!("vault-copy-{id}")), "copy", p)
                .aria_label(format!("Copy {noun}: {label}"))
                .tooltip(|window, cx| Tooltip::new("Copy").build(window, cx))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_secret(&copy_id, cx))),
        )
        .child(
            crate::ui::widgets::delete_button(SharedString::from(format!("vault-delete-{id}")), format!("Delete {noun}: {label}"), p)
                .tooltip(|window, cx| Tooltip::new("Delete").build(window, cx))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.confirm_delete_credential(delete_id.clone(), cx))),
        );
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(div().flex().items_center().gap(px(12.)).child(tile).child(text).child(actions))
        .when(shown, |el| el.child(div().pl(px(44.)).child(revealed(id, secret, p))))
        .into_any_element()
}

/// The secret itself, in the terminal's monospace font, under its row.
fn revealed(id: &CredentialId, secret: &Secret, p: AppPalette) -> AnyElement {
    let well = |content: String| {
        div()
            .px(px(10.))
            .py(px(8.))
            .rounded(p.corner(8.))
            .bg(p.input)
            .border_1()
            .border_color(p.border)
            .font_family(p.mono_family)
            .text_size(px(12.5))
            .line_height(px(18.))
            .text_color(p.text)
            .child(content)
    };
    match secret {
        Secret::Password { password } if password.is_empty() => {
            div().text_size(px(12.)).text_color(p.text_faint).child("An empty password.").into_any_element()
        }
        Secret::Password { password } => well(password.clone()).into_any_element(),
        Secret::PrivateKey { key, passphrase } => div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                well(key.trim_end().to_string())
                    .id(SharedString::from(format!("vault-key-{id}")))
                    .max_h(px(180.))
                    .overflow_y_scroll(),
            )
            .child(
                div().text_size(px(12.)).text_color(p.text_muted).child(match passphrase {
                    Some(phrase) if !phrase.is_empty() => format!("Passphrase: {phrase}"),
                    _ => "No passphrase.".to_string(),
                }),
            )
            .into_any_element(),
    }
}

fn nothing_saved(p: AppPalette) -> AnyElement {
    vault_message(
        "key-round",
        "Nothing saved yet",
        "Tick Remember when you type a password, or choose a key file in a host's form. What you save is kept here, encrypted with your master password.",
        None,
        p,
    )
}

/// The page's empty and locked states: an icon over a short explanation.
fn vault_message(icon: &str, title: &str, hint: &str, action: Option<AnyElement>, p: AppPalette) -> AnyElement {
    group(
        p,
        vec![
            div()
                .py(px(24.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .size(px(40.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(p.corner(10.))
                        .bg(p.muted)
                        .child(icon_el(icon, 18., p.text_muted)),
                )
                .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(title.to_string()))
                .child(
                    div()
                        .max_w(px(380.))
                        .text_center()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(p.text_muted)
                        .child(hint.to_string()),
                )
                .children(action.map(|a| div().pt(px(4.)).child(a)))
                .into_any_element(),
        ],
    )
}
