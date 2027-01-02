//! Locking and unlocking the Vault, and the sidebar's vault row with its unlock popover.

use super::*;

/// Under a new master password, the one sentence that must not be skimmed past.
const NO_RECOVERY: &str =
    "If you forget your master password, Komando can't recover the passwords or keys in your vault. You keep your projects and hosts.";

/// What a new master password is for, and the one rule it must follow (see `Vault::create`).
pub(super) const MASTER_PASSWORD_HINT: &str =
    "Use at least 8 characters. This password unlocks your vault and is separate from your server login.";

/// Whether the auto-lock timer saves the last activity (`now`) for a remembered unlock, `saved` being
/// what was saved before. It is an encrypted file written through to the disk, from the UI thread, so
/// not at every look while someone types: a twentieth of the time behind is close enough, and only
/// shortens the unlock after a crash. Closing Komando saves the activity as it is.
fn activity_worth_saving(saved: SystemTime, now: SystemTime, minutes: u32) -> bool {
    now.duration_since(saved).map_or(true, |since| since >= Duration::from_secs(u64::from(minutes) * 60 / 20))
}

/// A line under a password field, with its icon: an error, or what the password is for.
pub(super) fn field_note(icon: &str, text: impl IntoElement, color: Hsla) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(px(6.))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(color)
        .child(div().flex_shrink_0().pt(px(1.)).child(icon_el(icon, 13., color)))
        .child(div().flex_1().min_w_0().child(text))
}

/// The warning box with [`NO_RECOVERY`], for setting a master password.
pub(super) fn no_recovery_warning(p: AppPalette) -> gpui::Div {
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
        .child(div().flex_1().min_w_0().child(NO_RECOVERY))
}

impl Workspace {
    // ---- vault ------------------------------------------------------------------------

    /// Ask for the master password, saying why (`reason`). What waits for it is in `pending`.
    /// Asked again while the dialog is open (two hosts opened at once), it stays as it is.
    pub(super) fn show_unlock(&mut self, reason: impl Into<String>, window: &mut Window, cx: &mut Context<Self>) {
        // The password popover is anchored to a row in the sidebar.
        self.w.sidebar_visible = true;
        if let Some(state) = self.w.unlock.as_mut() {
            if self.pending.iter().filter(|(window, _)| *window == self.w.id).count() > 1 {
                // Several things wait now, so no one reason covers them.
                state.reason.clear();
            }
            let password = state.password.clone();
            password.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
            return;
        }
        self.vault_exists = Vault::exists(&self.data_dir);
        let creating = !self.vault_exists;
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(if creating { "New master password" } else { "Master password" })
        });
        let confirm = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Repeat master password"));
        for input in [&password, &confirm] {
            let sub = cx.subscribe_entered(input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.submit_unlock(window, cx),
                    // Typing again answers "wrong password".
                    InputEvent::Change => {
                        if let Some(state) = this.w.unlock.as_mut()
                            && state.error.take().is_some()
                        {
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            });
            self._subscriptions.push(sub);
        }
        password.update(cx, |state, cx| state.focus(window, cx));
        let focus = cx.focus_handle();
        self.w.unlock = Some(UnlockState { creating, focus, password, confirm, error: None, busy: false, reason: reason.into() });
        cx.notify();
    }

    fn submit_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.w.unlock.as_mut() else { return };
        if state.busy {
            return;
        }
        let password = zeroize::Zeroizing::new(state.password.read(cx).value().to_string());
        let creating = state.creating;
        if creating && *password != *state.confirm.read(cx).value() {
            state.error = Some("The two passwords don't match.".into());
            cx.notify();
            return;
        }
        state.busy = true;
        state.error = None;
        cx.notify();
        let dir = self.data_dir.clone();
        let task = cx.background_spawn(async move {
            if creating { Vault::create(&dir, &password) } else { Vault::unlock(&dir, &password) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_entered(cx, |this, window, cx| this.finish_unlock(result, window, cx));
        })
        .detach();
    }

    /// The master password was checked (or the new Vault made). The popover may have been
    /// dismissed meanwhile: a right password still unlocks, and whatever waits for a popover
    /// opened again since goes ahead.
    fn finish_unlock(&mut self, result: anyhow::Result<Vault>, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.unlock_asked();
        let asked_here = self.w.unlock.is_some();
        match result {
            Ok(_) if self.vault.is_some() => {}
            Ok(vault) => {
                self.vault = Some(vault);
                self.vault_exists = true;
                // Unlocked in one window, it is unlocked in all: every popover closes.
                for state in self.states_mut() {
                    state.unlock = None;
                }
                self.last_activity = SystemTime::now();
                let pending = if asked { std::mem::take(&mut self.pending) } else { vec![] };
                self.sync_remembered_unlock_with_notice(cx);
                let here = self.w.id;
                // Not from under a dialog opened meanwhile: typing would go to the Session behind it.
                if asked_here && self.w.overlay.is_none() && !pending.iter().any(|(window, _)| *window == here) {
                    self.focus_active(window, cx);
                }
                // Each goes ahead in the window it was asked for in.
                for (asked_in, job) in pending {
                    if asked_in == here {
                        self.run_unlocked(job, window, cx);
                    } else {
                        self.defer_in_window(asked_in, cx, move |this, window, cx| this.run_unlocked(job, window, cx));
                    }
                }
            }
            Err(err) => {
                let exists = Vault::exists(&self.data_dir);
                if let Some(state) = self.w.unlock.as_mut().filter(|state| state.busy) {
                    state.busy = false;
                    // A vault created elsewhere since the dialog opened: ask for its password now.
                    if state.creating && exists {
                        state.creating = false;
                    }
                    state.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
    }

    /// What waited for the Vault, now that it is unlocked.
    fn run_unlocked(&mut self, job: Pending, window: &mut Window, cx: &mut Context<Self>) {
        match job {
            Pending::Open { project_id, host_id, protocol: Protocol::Sftp, .. } => self.open_files(&project_id, &host_id, window, cx),
            Pending::Open { project_id, host_id, protocol: Protocol::Ftp, .. } => self.open_ftp(&project_id, &host_id, window, cx),
            Pending::Open { project_id, host_id, .. } => self.open_host(&project_id, &host_id, window, cx),
            Pending::Reconnect { session } => self.reconnect(session, window, cx),
            Pending::Desktop { session } => self.connect_desktop(session, window, cx),
            Pending::SaveDesktop { host_id, protocol, user, password, endpoint } => {
                if self.desktop_endpoint(&host_id, protocol) == endpoint {
                    self.save_desktop_password(&host_id, protocol, user, password, cx)
                } else {
                    self.show_toast("The password wasn't saved: the remote desktop's address changed since it signed in.", cx);
                }
            }
            Pending::Save { session, hop, at, password } => self.save_password(session, hop, &at, password, cx),
            Pending::Form => self.submit_form(window, cx),
        }
    }

    /// What was asked for in this window, waiting for the Vault.
    pub(super) fn pending_here(&self) -> impl DoubleEndedIterator<Item = &Pending> {
        let here = self.w.id;
        self.pending.iter().filter(move |(window, _)| *window == here).map(|(_, job)| job)
    }

    /// The form that waited for the Vault has closed: unlocking mustn't save the next one opened.
    /// The popover goes with it, unless something else waits for it.
    pub(super) fn forget_pending_form(&mut self) {
        let here = self.w.id;
        let before = self.pending.len();
        self.pending.retain(|(window, job)| *window != here || !matches!(job, Pending::Form));
        if self.pending.len() < before && self.pending_here().next().is_none() {
            self.w.unlock = None;
        }
    }

    /// "Not now", ✕ or Escape on the master password popover, or a second click on the vault row. A connection still goes ahead
    /// and asks for the server's password instead; anything else is dropped.
    pub(super) fn skip_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.w.unlock = None;
        // What was asked for in other windows still waits for their popovers.
        let here = self.w.id;
        let (skipped, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending).into_iter().partition(|(window, _)| *window == here);
        self.pending = waiting;
        for (_, job) in skipped {
            match job {
                Pending::Open { project_id, host_id, protocol, .. } => self.open_host_session(&project_id, &host_id, protocol, window, cx),
                Pending::Reconnect { session } => self.reconnect_with(session, false, window, cx),
                // Connects without the saved password: the desktop asks for one.
                Pending::Desktop { session } => self.connect_desktop_without_vault(session, window, cx),
                Pending::Form => self.show_form_error(
                    "Key files and passwords go into the vault: unlock it, or leave them out.",
                    cx,
                ),
                // "Remember" was ticked: say why nothing was remembered.
                Pending::Save { .. } | Pending::SaveDesktop { .. } => {
                    self.show_toast("The password wasn't saved, as the vault stayed locked. Komando asks for it next time.", cx)
                }
            }
        }
        if self.w.overlay.is_none() {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    pub(super) fn lock_vault(&mut self, cx: &mut Context<Self>) {
        self.vault_revealed.clear();
        if self.vault.take().is_some() {
            self.vault_exists = true;
            self.show_toast("Vault locked. Open sessions stay connected.", cx);
        }
        self.clear_remembered_unlock(cx);
        cx.notify();
    }

    fn clear_remembered_unlock(&mut self, cx: &mut Context<Self>) {
        self.remembered_unlock = None;
        if let Err(err) = Vault::forget_unlock(&self.data_dir) {
            log::warn!("{err:#}");
            self.show_toast("Vault locked in this window, but its saved unlock couldn't be removed. Check folder permissions.", cx);
        }
    }

    /// Minutes without use before the Vault locks: the user's choice, or a policy's shorter
    /// limit. 0 keeps it unlocked until Komando closes.
    pub(super) fn auto_lock_minutes(&self) -> u32 {
        crate::policy::current().auto_lock(self.settings.auto_lock_minutes)
    }

    pub(super) fn sync_remembered_unlock(&mut self) -> anyhow::Result<()> {
        let minutes = self.auto_lock_minutes();
        let Some(vault) = &self.vault else { return Ok(()) };
        let current = (self.last_activity, minutes);
        if self.remembered_unlock != Some(current) {
            vault.remember_unlock(minutes, self.last_activity)?;
            self.remembered_unlock = Some(current);
        }
        Ok(())
    }

    pub(super) fn sync_remembered_unlock_with_notice(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = self.sync_remembered_unlock() {
            log::warn!("Could not remember vault unlock: {err:#}");
            let system = if cfg!(windows) { "Windows" } else { "Komando" };
            self.show_toast(format!("Vault unlocked for this window, but {system} couldn't remember it across restarts."), cx);
        }
    }

    /// The Vault is unlocked and nothing happened for longer than the auto-lock time.
    pub(super) fn idle_past_auto_lock(&self) -> bool {
        let minutes = self.auto_lock_minutes();
        minutes > 0
            && self.vault.is_some()
            && self.last_activity.elapsed().map_or(true, |idle| idle >= Duration::from_secs(minutes as u64 * 60))
    }

    /// Not tied to a window: it keeps going whichever windows close.
    pub(super) fn start_auto_lock(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(20)).await;
                let alive = this.update(cx, |this, cx| {
                    let minutes = this.auto_lock_minutes();
                    let saved = this.remembered_unlock.filter(|(_, saved)| *saved == minutes);
                    if this.idle_past_auto_lock() {
                        this.lock_vault(cx);
                    } else if saved.is_none_or(|(at, _)| activity_worth_saving(at, this.last_activity, minutes))
                        && let Err(err) = this.sync_remembered_unlock()
                    {
                        log::warn!("Could not refresh remembered vault unlock: {err:#}");
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Workspace {
    /// The sidebar's vault row, above Transfers: there while the Vault is locked, gone once
    /// it is unlocked. A click opens the master password popover out of it (a second click
    /// closes it), and anything else that needs the Vault opens the popover here too. Before a
    /// Vault exists the row shows only while the popover asks for a new master password.
    pub(super) fn render_vault_row(&self, compact: bool, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.w.unlock.as_ref();
        if open.is_none() && (self.vault.is_some() || !self.vault_exists) {
            return None;
        }
        let creating = open.is_some_and(|state| state.creating);
        let label = if creating { "Set up vault" } else { "Vault locked" };
        let row = div()
            .id("vault-row")
            .role(gpui::Role::Button)
            .aria_label(if open.is_some() { label.to_string() } else { format!("{label}, unlock") })
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
            .relative()
            .h(px(34.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(p.corner(8.))
            .border_1()
            .border_color(p.brand.opacity(if open.is_some() { 0.6 } else { 0.3 }))
            .bg(p.brand_soft)
            .cursor_pointer()
            .text_size(px(12.5))
            .font_weight(crate::theme::MEDIUM)
            .text_color(p.active_text)
            .hover(move |s| s.bg(p.interactive_surface(p.brand_soft, p.active_text, false)))
            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                if this.w.unlock.is_some() {
                    this.skip_unlock(window, cx);
                } else {
                    this.show_unlock("Unlock to connect with your saved passwords and keys.", window, cx);
                }
            }))
            .child(icon_el("lock-keyhole", 14., p.active_text))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(open.is_none() && !compact, |el| el.child(div().flex_shrink_0().whitespace_nowrap().text_size(px(11.5)).text_color(p.active_text).child("Unlock")))
            .child(icon_el("chevron-right", 14., p.active_text))
            .children(open.map(|state| self.render_unlock(state, p, cx)));
        Some(row.into_any_element())
    }

    /// The master password popover, drawn upward from the vault row's right edge over the
    /// terminal area, its bottom level with the row. It is not a modal: there is no backdrop and
    /// the rest of the window keeps working. It must not be mistaken for a server's password
    /// question (a plain card titled "Password for …"): it carries the vault badge and names
    /// Komando's vault.
    fn render_unlock(&self, state: &UnlockState, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let p = p.panel();
        let creating = state.creating;
        let skip_label = if self.pending_here().any(|job| matches!(job, Pending::Open { .. } | Pending::Reconnect { .. })) {
            "Use server password"
        } else {
            "Not now"
        };
        let header = div()
            .flex()
            .items_start()
            .gap(px(12.))
            .child(badge("lock-keyhole", p.brand, 36.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(if creating { "Create a master password" } else { "Unlock your vault" }),
                    )
                    .when(!state.reason.is_empty(), |el| {
                        el.child(
                            div()
                                .pt(px(2.))
                                .text_size(px(12.5))
                                .line_height(px(18.))
                                .text_color(p.text_muted)
                                .child(state.reason.clone()),
                        )
                    }),
            )
            // Same as the skip button or Escape.
            .child(
                close_x("unlock-close", p)
                    .flex_shrink_0()
                    .mt(px(-4.))
                    .mr(px(-6.))
                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.skip_unlock(window, cx))),
            );

        let form = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            // Inset by the focus ring's width, so the ring lines up with the card below
            // instead of reaching past it.
            .child(div().px(px(3.)).child(password_input(&state.password, p)))
            .when(creating, |el| el.child(div().px(px(3.)).child(password_input(&state.confirm, p))))
            // Under the field, always one note so a wrong password doesn't move the card: the
            // error, or else what the password is for. The new-password hint takes two lines,
            // and the slot keeps them for a shorter error.
            .child(
                div().when(creating, |el| el.min_h(px(34.))).child(match &state.error {
                    Some(error) => field_note("circle-alert", error.clone(), p.danger),
                    None if creating => field_note("key-round", MASTER_PASSWORD_HINT, p.text_muted),
                    None => field_note("key-round", "The password for Komando's vault, not a server's.", p.text_muted),
                }),
            );

        // The one sentence that must not be skimmed past.
        let warning = creating.then(|| no_recovery_warning(p));

        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(p.border)
            .child(
                // Its text lines up with the content above; the hover background reaches out.
                button("unlock-skip", skip_label, ButtonKind::Ghost, p)
                    .ml(px(-12.))
                    .on_click(cx.listener_in(|this, _, window, cx| this.skip_unlock(window, cx))),
            )
            .child(div().flex_1())
            .child(
                // As wide as its wider label, so it doesn't change size while it works.
                crate::ui::widgets::stable_button(
                    "unlock",
                    match (creating, state.busy) {
                        (true, false) => "Create vault",
                        (true, true) => "Creating…",
                        (false, false) => "Unlock",
                        (false, true) => "Unlocking…",
                    },
                    if creating { &["Create vault", "Creating…"] } else { &["Unlock", "Unlocking…"] },
                    ButtonKind::Primary,
                    !state.busy,
                    p,
                )
                .on_click(cx.listener_in(|this, _, window, cx| this.submit_unlock(window, cx))),
            );

        let card = div()
            .id("unlock-popover")
            .track_focus(&state.focus)
            .role(gpui::Role::Dialog)
            .aria_label("Komando vault")
            // Clicks on it must not reach the terminal underneath (it would take the focus).
            .occlude()
            .relative()
            .w(px(380.))
            .rounded(p.corner(14.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .rounded(p.corner(14.))
                    .child(
                        div()
                            .px(px(20.))
                            .pt(px(16.))
                            .pb(px(16.))
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(header)
                            .children(warning)
                            .child(form),
                    )
                    .child(actions),
            )
            // Slides out of the row to the right as it fades in.
            .with_animation(
                "unlock-popover-in",
                Animation::new(Duration::from_millis(160)).with_easing(gpui::ease_out_quint()),
                |el, t| el.opacity(t).left(px(-10. * (1. - t))),
            );
        // From the row's right edge: past the sidebar's inner padding and the gap between the
        // islands, so the card starts just inside the terminal area and grows upward from
        // the footer row. It stays in the window when the window is short.
        div()
            .absolute()
            .bottom_0()
            .right_0()
            .size_0()
            .child(
                deferred(
                    anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(8. + ISLAND_GAP + 8.), px(4.)))
                        .snap_to_window_with_margin(px(ISLAND_GAP))
                        .child(card),
                )
                .with_priority(5),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;

    #[test]
    fn typing_saves_the_unlock_only_now_and_then() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        // An hour of typing, looked at every 20 seconds: how often the unlock is written.
        let writes = |minutes: u32| {
            let (mut saved, mut writes) = (start, 0);
            for tick in 1..=180 {
                let now = start + Duration::from_secs(20 * tick);
                if activity_worth_saving(saved, now, minutes) {
                    (saved, writes) = (now, writes + 1);
                }
                // Never so far behind that the vault would lock much early after a crash.
                let behind = now.duration_since(saved).unwrap();
                assert!(behind <= Duration::from_secs(u64::from(minutes) * 3 + 20), "{minutes}: {behind:?}");
            }
            writes
        };
        assert_eq!([5, 15, 60, 8 * 60].map(writes), [180, 60, 20, 2]);
        // The clock went back: saved as it is now.
        assert!(activity_worth_saving(start, start - Duration::from_secs(5), 60));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::keyboard_tests::Probe;
    use super::*;

    /// The popover works beside a dialog: unlocking there mustn't hand the keyboard to the
    /// terminal behind the dialog.
    #[test]
    fn unlocking_beside_a_dialog_keeps_the_keyboard_from_the_session_behind_it() {
        Probe::run(|probe, cx| {
            let terminal = probe.with(cx, |this, window, cx| {
                let item = ItemKey::Host { project: "lab".into(), host: "web01".into() };
                this.add_session(item, SessionKind::Ssh { host_id: "web01".into() }, "web01", window, cx)
            });
            for dialog in [true, false] {
                let vault = probe.with(cx, |this, window, cx| {
                    let vault = match Vault::exists(&this.data_dir) {
                        false => Vault::create(&this.data_dir, "correct horse").unwrap(),
                        true => Vault::unlock(&this.data_dir, "correct horse").unwrap(),
                    };
                    this.vault = None;
                    if dialog {
                        this.open_new_host("lab".into(), window, cx);
                    }
                    this.show_unlock("Unlock to connect.", window, cx);
                    vault
                });
                assert!(probe.with(cx, |this, window, cx| this.unlock_focused(window, cx)));
                probe.with(cx, |this, window, cx| this.finish_unlock(Ok(vault), window, cx));
                let typing = probe.with(cx, |_, window, cx| terminal.read(cx).focus_handle(cx).contains_focused(window, cx));
                assert_eq!(typing, !dialog);
                probe.with(cx, |this, window, cx| {
                    assert!(this.vault.is_some() && this.w.unlock.is_none());
                    assert_eq!(this.w.overlay.is_some(), dialog);
                    this.close_overlay(window, cx);
                });
            }
        });
    }
}
