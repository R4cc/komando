//! Settings → Vault: whether the Vault is locked and when it locks by itself, changing the
//! Master Password, then every saved password and key, what signs in with it, and ways to see,
//! copy or delete it (shown only while the Vault is unlocked).

use std::collections::HashMap;
use std::rc::Rc;

use super::settings::{group, long_group, setting_row, setting_row_below, settings_block};
use super::vault::{MASTER_PASSWORD_HINT, no_recovery_warning};
use super::*;
use crate::model::CredentialId;
use crate::ui::desktop_view::CopiedSecret;
use crate::vault::Secret;

/// A copied secret is taken off the clipboard after this, if it is still there.
const CLIPBOARD_CLEAR: Duration = Duration::from_secs(30);

/// Idle time before the vault locks, in minutes; 0 keeps it unlocked until Komando closes.
pub(super) const AUTO_LOCK_CHOICES: [(u32, &str); 8] = [
    (crate::model::SHORTEST_AUTO_LOCK, "5 min"),
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 h"),
    (8 * 60, "8 h"),
    (24 * 60, "1 day"),
    (7 * 24 * 60, "7 days"),
    (0, "Until restart"),
];

/// The dialog that changes the Master Password: the current one, then the new one twice.
pub(super) struct MasterPasswordForm {
    current: Entity<InputState>,
    new: Entity<InputState>,
    confirm: Entity<InputState>,
    error: Option<String>,
    /// The Vault is being encrypted again in the background: Argon2id takes a moment, which
    /// must not freeze the window.
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    fn master_password_form(&mut self) -> Option<&mut MasterPasswordForm> {
        match &mut self.w.overlay {
            Some(Overlay::MasterPassword(form)) => Some(form),
            _ => None,
        }
    }

    /// Settings → Vault → Change. The Vault may be locked: the current password is asked
    /// either way, and a locked Vault stays locked.
    fn open_master_password_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        let masked = |window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).masked(true));
        let (current, new, confirm) = (masked(window, cx), masked(window, cx), masked(window, cx));
        let mut subscriptions = Vec::new();
        for input in [&current, &new, &confirm] {
            subscriptions.push(cx.subscribe_entered(input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_master_password(window, cx),
                // Typing again answers the complaint.
                InputEvent::Change => {
                    if let Some(form) = this.master_password_form()
                        && form.error.take().is_some()
                    {
                        cx.notify();
                    }
                }
                _ => {}
            }));
        }
        current.update(cx, |input, cx| input.focus(window, cx));
        self.w.overlay = Some(Overlay::MasterPassword(MasterPasswordForm {
            current,
            new,
            confirm,
            error: None,
            busy: false,
            _subscriptions: subscriptions,
        }));
        cx.notify();
    }

    fn submit_master_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.master_password_form() else { return };
        if form.busy {
            return;
        }
        let current = zeroize::Zeroizing::new(form.current.read(cx).value().to_string());
        let new = zeroize::Zeroizing::new(form.new.read(cx).value().to_string());
        let complaint = if current.is_empty() {
            Some("Type the current master password.")
        } else if *new != *form.confirm.read(cx).value() {
            Some("The two new passwords don't match.")
        } else if *new == *current {
            Some("The new master password is the same as the current one.")
        } else {
            None
        };
        if let Some(complaint) = complaint {
            form.error = Some(complaint.into());
            cx.notify();
            return;
        }
        form.busy = true;
        form.error = None;
        cx.notify();
        let dir = self.data_dir.clone();
        let task = cx.background_spawn(async move { Vault::change_master_password(&dir, &current, &new) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_entered(cx, |this, window, cx| this.finish_master_password(result, window, cx));
        })
        .detach();
    }

    /// The Vault was encrypted again, or not. The dialog may have been closed meanwhile; a
    /// change that went through still counts, so an unlocked Vault takes the new key either way.
    fn finish_master_password(&mut self, result: anyhow::Result<Vault>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Ok(vault) => {
                // Still on the old key, the next save here would fail.
                if self.vault.is_some() {
                    self.vault = Some(vault);
                    // A remembered unlock holds the old key: save the new one in its place.
                    self.remembered_unlock = None;
                    self.sync_remembered_unlock_with_notice(cx);
                }
                if self.master_password_form().is_some() {
                    self.close_overlay(window, cx);
                }
                self.show_toast("Master password changed.", cx);
            }
            Err(err) => match self.master_password_form() {
                Some(form) => {
                    form.busy = false;
                    let error = format!("{err:#}");
                    // Back to the field to type again, its text selected to type over.
                    if error == Vault::WRONG_CURRENT_PASSWORD {
                        form.current.update(cx, |input, cx| {
                            input.focus(window, cx);
                            input.select_all(window, cx);
                        });
                    }
                    form.error = Some(error);
                }
                None => self.show_toast(format!("The master password wasn't changed: {err:#}"), cx),
            },
        }
        cx.notify();
    }

    pub(super) fn render_master_password_form(&self, form: &MasterPasswordForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let field = |label: &str, hint: Option<&str>, input: &Entity<InputState>| {
            form_field(label, hint, password_input(input, p).into_any_element(), p)
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(field("Current master password", None, &form.current))
            .child(field("New master password", Some(MASTER_PASSWORD_HINT), &form.new))
            .child(field("Repeat new master password", None, &form.confirm))
            .child(no_recovery_warning(p))
            .into_any_element();
        // As wide as its wider label, so it doesn't change size while it works.
        let change = crate::ui::widgets::stable_button(
            "master-password-change",
            if form.busy { "Changing…" } else { "Change password" },
            &["Change password", "Changing…"],
            ButtonKind::Primary,
            !form.busy,
            p,
        )
        .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.submit_master_password(window, cx)));
        super::highlights::form_dialog(
            "master-password-form",
            "Change master password",
            None,
            body,
            form.error.clone(),
            None,
            change.into_any_element(),
            p,
            cx,
        )
    }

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

    /// How long the Vault stays unlocked without use. Under a policy only the times it allows
    /// are offered, with its own limit for the longest.
    pub(super) fn auto_lock_choice(
        &self,
        id: &'static str,
        choices: &'static [(u32, &'static str)],
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let minutes = self.auto_lock_minutes();
        let policy = crate::policy::current();
        let Some(limit) = policy.vault_auto_lock_minutes.filter(|limit| *limit > 0) else {
            return Self::setting_choice(id, choices, minutes, p, cx, |s, minutes| s.auto_lock_minutes = minutes, Self::save_auto_lock);
        };
        let mut offered: Vec<(u32, SharedString)> = choices
            .iter()
            .filter(|(choice, _)| *choice > 0 && *choice < limit)
            .map(|&(choice, label)| (choice, label.into()))
            .collect();
        let named = choices.iter().find(|(choice, _)| *choice == limit).map(|&(_, label)| label.into());
        offered.push((limit, named.unwrap_or_else(|| format!("{limit} min").into())));
        let options: Vec<_> = offered.iter().map(|(choice, label)| (label.clone(), *choice == minutes)).collect();
        let choice = segmented(id, &options, p, cx, move |this, i, _, cx| {
            this.settings.auto_lock_minutes = offered[i].0;
            this.save_auto_lock(cx);
        });
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(choice)
            .child(div().text_size(px(12.)).text_color(p.text_muted).child(crate::policy::MANAGED))
            .into_any_element()
    }

    /// The Vault's state with the one action it offers (lock, unlock or set up), and auto-lock.
    fn vault_lock_settings(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (state, action) = if self.vault.is_some() {
            (
                "Unlocked.",
                button("vault-lock", "Lock now", ButtonKind::Secondary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.lock_vault(cx)))
                    .into_any_element(),
            )
        } else if self.vault_exists {
            (
                "Locked.",
                button("vault-unlock", "Unlock", ButtonKind::Primary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                        this.show_unlock("Unlock to connect with your saved passwords and keys and see them here.", window, cx)
                    }))
                    .into_any_element(),
            )
        } else {
            (
                "Not set up yet.",
                button("vault-set-up", "Set up", ButtonKind::Secondary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                        this.show_unlock("Choose a master password to keep passwords and keys in the vault.", window, cx)
                    }))
                    .into_any_element(),
            )
        };
        // There to see before a vault exists, and usable once one does.
        let exists = self.vault_exists;
        let change_password = crate::ui::widgets::button_enabled("vault-change-password", "Change", ButtonKind::Secondary, exists, p)
            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                if this.vault_exists {
                    this.open_master_password_form(window, cx)
                }
            }))
            .into_any_element();
        let auto_lock = self.auto_lock_choice("auto-lock", &AUTO_LOCK_CHOICES, p, cx);
        group(
            p,
            vec![
                setting_row(p, "Vault", state, action),
                setting_row(
                    p,
                    "Master password",
                    "The password that unlocks the vault. Changing it keeps everything saved.",
                    change_password,
                ),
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

        let uses: Rc<HashMap<String, Vec<String>>> =
            Rc::new(self.library.all_credential_uses().into_iter().map(|(id, uses)| (id.to_string(), uses)).collect());
        let mut sections = Vec::new();
        let mut grouped = HashSet::new();
        for (project, ids) in self.library.credentials_by_project() {
            let ids: Vec<&CredentialId> = ids.into_iter().filter(|id| vault.get(id).is_some()).collect();
            if !ids.is_empty() {
                grouped.extend(ids.iter().map(|id| id.as_str()));
                // Scope row/action ids: a shared Credential can appear in several Projects.
                sections.push(
                    div()
                        .id(SharedString::from(format!("vault-project-{}", project.id)))
                        .child(settings_block(&project.name, p, self.credential_group(ids, uses.clone(), p, cx)))
                        .into_any_element(),
                );
            }
        }
        let others: Vec<&CredentialId> = items.into_iter().map(|(id, _)| id).filter(|id| !grouped.contains(id.as_str())).collect();
        if !others.is_empty() {
            sections.push(settings_block("Other saved items", p, self.credential_group(others, uses, p, cx)));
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
                            button("vault-hide-all", "Hide all", ButtonKind::Ghost, p).on_click(cx.listener_in(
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

    /// The rows of the Credentials `ids`, in that order. There can be hundreds.
    fn credential_group(
        &self,
        ids: Vec<&CredentialId>,
        uses: Rc<HashMap<String, Vec<String>>>,
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Those shown are taller, and their key's text keeps how far it is scrolled.
        let revealed: Vec<usize> = (0..ids.len()).filter(|&i| self.vault_revealed.contains(ids[i])).collect();
        // Their text wraps, so they are as tall as what it says and its font make them.
        let shown: Vec<_> = revealed
            .iter()
            .map(|&i| match self.vault.as_ref().and_then(|v| v.get(ids[i])).map(|c| &c.secret) {
                Some(Secret::Password { password }) => (i, password.as_str(), None),
                Some(Secret::PrivateKey { key, passphrase }) => (i, key.as_str(), passphrase.as_deref()),
                None => (i, "", None),
            })
            .collect();
        let ids: Vec<CredentialId> = ids.into_iter().cloned().collect();
        let look = (ids.clone(), shown, p.mono_family);
        let row = cx.processor(move |this, i: usize, _, cx| {
            let id = &ids[i];
            let Some(credential) = this.vault.as_ref().and_then(|v| v.get(id)) else { return div().into_any_element() };
            let uses = uses.get(id).map(Vec::as_slice).unwrap_or_default();
            credential_row(id, &credential.label, &credential.secret, uses, this.vault_revealed.contains(id), p, cx)
        });
        long_group("vault-rows", look.0.len(), look, p, row, |rows| rows.keep(revealed))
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
        let copied = Instant::now();
        self.copied_secret = Some((copied, zeroize::Zeroizing::new(text)));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLIPBOARD_CLEAR).await;
            let _ = this.update(cx, |this, cx| {
                // Unless it, or another one, was copied since: that copy has 30 seconds of its own.
                if this.copied_secret.as_ref().is_some_and(|(at, _)| *at == copied) {
                    this.clear_copied_secret(cx);
                }
            });
        })
        .detach();
    }

    /// Take the secret last copied off the clipboard, if it is still there: its time is up, or
    /// Komando is closing, and nothing would clear it afterwards.
    pub(super) fn clear_copied_secret(&mut self, cx: &mut Context<Self>) {
        let Some((_, text)) = self.copied_secret.take() else { return };
        if cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|now| now == *text) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        }
        CopiedSecret::cleared(&text, cx);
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
        self.w.overlay = Some(Overlay::Confirm {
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
        .child(div().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).truncate().child(label.to_string()))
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
                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| this.toggle_revealed(&show_id, cx))),
        )
        .child(
            icon_button(SharedString::from(format!("vault-copy-{id}")), "copy", p)
                .aria_label(format!("Copy {noun}: {label}"))
                .tooltip(|window, cx| Tooltip::new("Copy").build(window, cx))
                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| this.copy_secret(&copy_id, cx))),
        )
        .child(
            crate::ui::widgets::delete_button(SharedString::from(format!("vault-delete-{id}")), format!("Delete {noun}: {label}"), p)
                .tooltip(|window, cx| Tooltip::new("Delete").build(window, cx))
                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| this.confirm_delete_credential(delete_id.clone(), cx))),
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
                .child(div().text_size(px(14.)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(title.to_string()))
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use gpui::WindowOptions;

    /// Run `check` on a Workspace whose Vault (master password "correct horse") holds one
    /// password, in a headless window, then quit.
    fn with_a_vault(check: impl FnOnce(&mut Workspace, &std::path::Path, &mut Window, &mut Context<Workspace>) + 'static) {
        let dir = std::env::temp_dir().join(format!("komando-master-password-{}", uuid::Uuid::new_v4()));
        Settings { check_for_updates: false, onboarded: true, ..Settings::default() }.save(&dir).unwrap();
        Vault::create(&dir, "correct horse").unwrap();
        let data_dir = dir.clone();
        gpui_platform::headless().run(move |cx| {
            crate::init(cx);
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let workspace = cx.new(|cx| Workspace::new(data_dir.clone(), Startup::default(), window, cx));
                workspace.update(cx, |this, cx| check(this, &data_dir, window, cx));
                workspace
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(10)).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn type_in(this: &mut Workspace, current: &str, new: &str, confirm: &str, window: &mut Window, cx: &mut Context<Workspace>) {
        let form = this.master_password_form().expect("the dialog is open");
        let fields = [(form.current.clone(), current), (form.new.clone(), new), (form.confirm.clone(), confirm)];
        for (field, text) in fields {
            field.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
        }
    }

    /// A Host clicked while the Vault is locked has no Session yet, but its row is the one
    /// selected until something else is shown.
    #[test]
    fn a_host_waiting_for_the_vault_stands_selected() {
        with_a_vault(|this, _, _, _| {
            let web = ItemKey::Host { project: "p".into(), host: "web01".into() };
            let db = ItemKey::Host { project: "p".into(), host: "db01".into() };
            let open = |host: &str, shown| Pending::Open { project_id: "p".into(), host_id: host.into(), protocol: Protocol::Ssh, shown };
            this.pending.push((this.w.id, open("web01", this.sessions.active())));
            assert!(this.item_state(&web).active);
            assert!(!this.item_state(&db).active);
            // The last one clicked.
            this.pending.push((this.w.id, open("db01", this.sessions.active())));
            assert!(!this.item_state(&web).active && this.item_state(&db).active);
            // Something else was shown since it was clicked.
            this.pending.push((this.w.id, open("web01", Some(999))));
            assert!(!this.item_state(&web).active && !this.item_state(&db).active);
        });
    }

    #[test]
    fn mistakes_are_caught_before_the_vault_is_touched() {
        with_a_vault(|this, _, window, cx| {
            this.open_master_password_form(window, cx);
            for (current, new, confirm, complaint) in [
                ("", "battery staple", "battery staple", "Type the current master password."),
                ("correct horse", "battery staple", "battery stapler", "The two new passwords don't match."),
                ("correct horse", "correct horse", "correct horse", "The new master password is the same as the current one."),
            ] {
                type_in(this, current, new, confirm, window, cx);
                this.submit_master_password(window, cx);
                let form = this.master_password_form().unwrap();
                assert_eq!(form.error.as_deref(), Some(complaint));
                assert!(!form.busy);
            }
        });
    }

    #[test]
    fn an_unlocked_vault_takes_the_new_key_and_a_locked_one_stays_locked() {
        with_a_vault(|this, dir, window, cx| {
            this.vault = Some(Vault::unlock(dir, "correct horse").unwrap());
            this.open_master_password_form(window, cx);
            let changed = Vault::change_master_password(dir, "correct horse", "battery staple");
            this.finish_master_password(changed, window, cx);
            assert!(this.w.overlay.is_none(), "the dialog closes");
            let id = this.vault.as_mut().unwrap().add(crate::vault::Credential {
                label: "ops".into(),
                secret: Secret::Password { password: "after".into() },
            }).expect("saves with the new key");
            assert!(Vault::unlock(dir, "battery staple").unwrap().get(&id).is_some());

            this.vault = None;
            this.open_master_password_form(window, cx);
            let changed = Vault::change_master_password(dir, "battery staple", "third password");
            this.finish_master_password(changed, window, cx);
            assert!(this.vault.is_none(), "changing the password doesn't unlock");

            this.open_master_password_form(window, cx);
            let failed = Vault::change_master_password(dir, "wrong horse!", "another one");
            this.finish_master_password(failed, window, cx);
            assert_eq!(this.master_password_form().unwrap().error.as_deref(), Some("The current master password is wrong."));
        });
    }
}
