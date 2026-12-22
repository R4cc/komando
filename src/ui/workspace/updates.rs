//! Updates in the sidebar footer and Settings → About.
//! The work itself is in `crate::update`; this is the state the page shows.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use super::settings::VERSION;
use crate::update::{self, InstallKind, Release};

pub(super) enum UpdateState {
    /// MSIX packages are managed by the Microsoft Store.
    Store,
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading { release: Release, done: Arc<AtomicU64>, total: u64 },
    /// The new program is in place (portable copy); a restart starts it.
    Ready(Release),
    Failed(String),
}

/// The sidebar's update button while an update is offered or downloading.
const UPDATE_ICON: &str = "circle-fading-arrow-up";

/// Linux and macOS have no in-place update yet: the update button opens the release page.
/// Store installs never show the sidebar update button. For other copies, avoid probing the
/// program's folder on every redraw.
fn opens_release_page() -> bool {
    !cfg!(windows)
}

/// How Linux and macOS users install a new version themselves, from the release page.
fn manual_update_steps() -> &'static str {
    if cfg!(target_os = "macos") {
        "Download the new version from the release page, quit Komando and drag the new one into Applications, replacing the old. macOS asks again before its first start. Open sessions close when you quit Komando."
    } else {
        "Download the new version from the release page, unpack it and run its install.sh. Open sessions close when you quit Komando."
    }
}

/// How often a running Komando looks whether today's usage ping is still due: it often stays
/// open for days.
const USAGE_PING_EVERY: Duration = Duration::from_secs(60 * 60);


/// What checking for updates does, in Settings and in the welcome tour.
pub(super) const UPDATE_CHECK_HINT: &str =
    "Look for a new version on GitHub when Komando starts. Nothing is downloaded or installed without asking.";
pub(super) const STORE_UPDATE_HINT: &str = "The Microsoft Store manages updates for this installation.";

impl Workspace {
    /// Send the usage ping shortly after start, then look again every hour (see `crate::usage`).
    pub(super) fn start_usage_ping(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(10)).await;
            loop {
                if this.update(cx, |this, cx| this.send_usage_ping(cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(USAGE_PING_EVERY).await;
            }
        })
        .detach();
    }

    /// Send today's usage ping if it is switched on and not sent yet. Not before the welcome
    /// tour is closed.
    pub(super) fn send_usage_ping(&mut self, cx: &mut Context<Self>) {
        if !self.settings.usage_ping || !self.settings.onboarded || crate::policy::current().disable_usage_statistics {
            return;
        }
        let data_dir = self.data_dir.clone();
        cx.background_spawn(async move {
            match crate::usage::ping_if_due(&data_dir) {
                Ok(true) => log::info!("Sent today's usage ping"),
                Ok(false) => {}
                Err(err) => log::debug!("Usage ping not sent: {err:#}"),
            }
        })
        .detach();
    }

    /// Ask GitHub for the latest release. `quiet` (the check at startup) keeps failures off
    /// the page: being offline isn't worth a message. Every update starts here, so this is where
    /// a policy stops them.
    pub(super) fn check_for_updates(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if crate::policy::current().disable_updates {
            return;
        }
        if matches!(self.update, UpdateState::Store | UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready(_)) {
            return;
        }
        self.update = UpdateState::Checking;
        cx.notify();
        let task = cx.background_spawn(async { update::fetch_latest() });
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            // A quick answer would only flash "Checking…": show it for a moment at least.
            let rest = crate::ui::widgets::MIN_SPIN.saturating_sub(started.elapsed());
            if !rest.is_zero() {
                cx.background_executor().timer(rest).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(release) if release.is_available_for(&update::install_kind()) => UpdateState::Available(release),
                    Ok(_) => UpdateState::UpToDate,
                    Err(_) if quiet => UpdateState::Idle,
                    Err(err) => UpdateState::Failed(format!("{err:#}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Before an update closes Komando: say so, and how many open sessions close with it, and
    /// go ahead only once confirmed (see `ConfirmAction::InstallUpdate`). Linux and macOS only
    /// open the release page, which closes nothing.
    pub(super) fn confirm_update(&mut self, cx: &mut Context<Self>) {
        let kind = update::install_kind();
        let open = self.sessions.iter().filter(|s| s.is_live()).count();
        let sessions = match open {
            0 => String::new(),
            1 => " The open session will close. Reconnect after the restart.".into(),
            n => format!(" All {n} open sessions in this window will close. Reconnect after the restart."),
        };
        let (title, body, action) = match (&self.update, &kind) {
            (UpdateState::Available(release), InstallKind::Unsupported) => {
                cx.open_url(&release.url);
                return;
            }
            (UpdateState::Available(release), InstallKind::Portable { .. }) => (
                format!("Update to Komando {}?", release.version_text()),
                format!(
                    "Komando downloads the portable EXE from GitHub and verifies its release signature. \
                     It then replaces the current EXE and restarts.{sessions}"
                ),
                ConfirmAction::InstallUpdate,
            ),
            (UpdateState::Available(release), InstallKind::Installer { all_users }) => (
                format!("Update to Komando {}?", release.version_text()),
                format!(
                    "Komando downloads the MSI from GitHub, verifies its release signature and closes. \
                     A PowerShell helper runs Windows Installer{} and reopens Komando.{sessions}",
                    if *all_users { " for all users (requires administrator approval)" } else { " for your account" },
                ),
                ConfirmAction::InstallUpdate,
            ),
            (UpdateState::Ready(release), _) => (
                format!("Restart into Komando {}?", release.version_text()),
                format!("Komando closes and starts again with the update.{sessions}"),
                ConfirmAction::RestartForUpdate,
            ),
            _ => return,
        };
        self.w.overlay = Some(Overlay::Confirm { title, body, action });
        cx.notify();
    }

    /// Download, install and restart from one click. A Windows helper finishes an MSI
    /// installation after this process has exited, then reopens the program.
    pub(super) fn install_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Available(release) = &self.update else { return };
        let release = release.clone();
        let kind = update::install_kind();
        if kind == InstallKind::Unsupported {
            // Linux and macOS: the release page has the download, and the user installs it.
            cx.open_url(&release.url);
            return;
        }
        let Some(asset) = release.asset_for(&kind).cloned() else {
            self.update = UpdateState::Failed(format!("Release {} has no file for this kind of install.", release.tag));
            cx.notify();
            return;
        };
        let dest = update::download_path(&kind, &release);
        let done = Arc::new(AtomicU64::new(0));
        self.update = UpdateState::Downloading { release: release.clone(), done: done.clone(), total: asset.size };
        cx.notify();

        let progress = done.clone();
        let data_dir = self.data_dir.clone();
        let task = cx.background_spawn(async move {
            let sha256 = update::download(&asset, &dest, progress)?;
            match &kind {
                InstallKind::Portable { exe } => {
                    update::verify_sha256(&dest, &sha256)?;
                    update::replace_exe(exe, &dest)?;
                }
                InstallKind::Installer { all_users } => update::run_installer(&dest, &sha256, *all_users, &data_dir)?,
                InstallKind::Unsupported => anyhow::bail!(update::MANUAL_UPDATE),
            }
            anyhow::Ok(kind)
        });
        // Redraw the progress bar while the download runs.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        matches!(this.update, UpdateState::Downloading { .. })
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(InstallKind::Portable { .. }) => {
                    this.update = UpdateState::Ready(release);
                    this.restart_for_update(cx);
                }
                // The helper is ready and waiting for this process to quit.
                Ok(_) => cx.quit(),
                Err(err) => {
                    this.update = UpdateState::Failed(format!("{err:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Start the new version and quit this one.
    pub(super) fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        let result = std::env::current_exe().map_err(anyhow::Error::from).and_then(|exe| update::relaunch(&exe));
        match result {
            Ok(()) => cx.quit(),
            Err(err) => {
                self.update = UpdateState::Failed(format!("{err:#}"));
                cx.notify();
            }
        }
    }

    /// A compact update action beside Settings. The footprint stays fixed while downloading.
    pub(super) fn render_update_button(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (icon, label, downloading) = match &self.update {
            // Not "download": the Transfers entry sits right above, and the two must not look
            // alike. Lucide's update icon, an arrow up out of a fading circle.
            UpdateState::Available(release) if opens_release_page() => {
                (UPDATE_ICON, format!("Open the release page for Komando {}", release.version_text()), false)
            }
            UpdateState::Available(release) => {
                (UPDATE_ICON, format!("Update to Komando {} and restart", release.version_text()), false)
            }
            UpdateState::Downloading { .. } => (UPDATE_ICON, "Downloading update".into(), true),
            UpdateState::Ready(_) => ("rotate-cw", "Restart to finish updating Komando".into(), false),
            UpdateState::Failed(_) => ("circle-alert", "Update failed. Open update settings".into(), false),
            _ => return None,
        };
        let color = if matches!(self.update, UpdateState::Failed(_)) { p.danger } else { p.brand };
        let owner = cx.entity().downgrade();
        Some(
            div()
                .id("sidebar-update")
                .role(gpui::Role::Button)
                .aria_label(label)
                .tab_index(if downloading { -1 } else { 0 })
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .relative()
                .size(px(32.))
                .flex_shrink_0()
                .rounded(p.corner(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(if matches!(self.update, UpdateState::Failed(_)) { p.danger.opacity(0.10) } else { p.brand_soft })
                .when(!downloading, |el| {
                    // Its fill is the selection's, so a hover darkens that rather than repeat it.
                    let rest = if matches!(self.update, UpdateState::Failed(_)) { p.background.blend(p.danger.opacity(0.10)) } else { p.brand_soft };
                    el.cursor_pointer().hover(move |s| s.bg(p.interactive_surface(rest, color, false)))
                })
                .child(icon_el(icon, 16., color))
                // The same ring as the Transfers entry: around the icon, filling clockwise, or
                // turning until the size is known.
                .when(downloading, |el| {
                    el.child(div().absolute().top(px(3.)).left(px(3.)).child(progress_ring(
                        "update-ring",
                        self.download_fraction(),
                        26.,
                        2.,
                        p.active,
                        p.brand,
                    )))
                })
                .tooltip(move |window, cx| {
                    let owner = owner.clone();
                    Tooltip::element(move |_, cx| {
                        owner.upgrade().map(|this| this.read(cx).render_update_tooltip(p)).unwrap_or_else(|| div().into_any_element())
                    })
                    .bg(p.surface)
                    .border_color(p.border)
                    .p(px(14.))
                    .rounded(p.corner(12.))
                    .build(window, cx)
                })
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.activate_update_button(window, cx)))
                .on_key_down(cx.listener_in(|this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.activate_update_button(window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    fn activate_update_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.update {
            UpdateState::Available(release) if update::install_kind() == InstallKind::Unsupported => cx.open_url(&release.url),
            UpdateState::Available(_) => self.confirm_update(cx),
            UpdateState::Ready(_) => self.confirm_update(cx),
            UpdateState::Failed(_) => self.open_settings(SettingsSection::About, window, cx),
            _ => {}
        }
    }

    fn download_fraction(&self) -> Option<f32> {
        match &self.update {
            UpdateState::Downloading { done, total, .. } if *total > 0 => {
                Some(done.load(Ordering::Relaxed).min(*total) as f32 / *total as f32)
            }
            _ => None,
        }
    }

    fn render_update_tooltip(&self, p: AppPalette) -> AnyElement {
        let (title, detail, action, release) = match &self.update {
            UpdateState::Available(release) => (
                format!("Komando {} is available", release.version_text()),
                format!("You have {}", update::current_version_text()),
                if opens_release_page() {
                    "Click to open the release page."
                } else {
                    "Click to update and restart. Open sessions close."
                },
                Some(release),
            ),
            UpdateState::Downloading { release, .. } => (
                format!("Downloading Komando {}", release.version_text()),
                format!("{}% downloaded", (self.download_fraction().unwrap_or(0.) * 100.).round() as u32),
                "Komando will install the update and restart automatically.",
                None,
            ),
            UpdateState::Ready(release) => (
                format!("Komando {} is ready", release.version_text()),
                "The download has been checked and installed.".into(),
                "Click to restart Komando. Open sessions close.",
                None,
            ),
            UpdateState::Failed(message) => {
                ("The update didn't finish".into(), message.clone(), "Click to review the error and try again.", None)
            }
            _ => return div().into_any_element(),
        };
        div()
            .w(px(300.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .font_family(p.font_family)
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(p.text_muted)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
                    .child(div().child(detail)),
            )
            .when_some(release, |el, release| {
                let notes = release.highlights();
                el.when(!notes.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(div().text_color(p.text).font_weight(crate::theme::MEDIUM).child("What's new"))
                            .children(notes.into_iter().map(|note| {
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().flex_shrink_0().text_color(p.text_faint).child("•"))
                                    .child(div().flex_1().min_w_0().line_clamp(3).text_ellipsis().child(note))
                            }))
                            .child(div().text_size(px(11.)).text_color(p.text_faint).child("Full release notes in Settings → About.")),
                    )
                })
            })
            .child(div().pt(px(10.)).border_t_1().border_color(p.border).text_size(px(11.)).child(action))
            .into_any_element()
    }

    /// The Updates group on the About page.
    pub(super) fn render_updates(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let mb = |bytes: u64| format!("{:.1}", bytes as f64 / 1_000_000.0);
        let managed = crate::policy::current().disable_updates;
        let (label, hint, hint_color, control): (String, String, Hsla, AnyElement) = match &self.update {
            UpdateState::Store => {
                let open = button("update-store", "Open Microsoft Store", ButtonKind::Secondary, p)
                    .on_click(|_, _, cx| cx.open_url("ms-windows-store://downloadsandupdates"));
                return settings::group(p, vec![
                    settings::setting_row(p, "Updates", STORE_UPDATE_HINT, open.into_any_element()),
                ]);
            }
            _ if managed => (
                format!("Komando {VERSION}"),
                "Your organization installs updates.".into(),
                p.text_muted,
                crate::ui::widgets::button_enabled("update-check", "Check for updates", ButtonKind::Secondary, false, p).into_any_element(),
            ),
            UpdateState::Idle => (
                format!("Komando {VERSION}"),
                "Check GitHub for a newer version.".into(),
                p.text_muted,
                button("update-check", "Check for updates", ButtonKind::Secondary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.check_for_updates(false, cx)))
                    .into_any_element(),
            ),
            UpdateState::Checking => (
                format!("Komando {VERSION}"),
                "Checking GitHub…".into(),
                p.text_muted,
                // Not a live button while it works: no pointer, no hover.
                crate::ui::widgets::button_enabled("update-checking", "Checking…", ButtonKind::Secondary, false, p).into_any_element(),
            ),
            UpdateState::UpToDate => (
                format!("Komando {VERSION}"),
                "You have the latest version.".into(),
                p.text_muted,
                button("update-check", "Check again", ButtonKind::Secondary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.check_for_updates(false, cx)))
                    .into_any_element(),
            ),
            UpdateState::Available(release) => {
                let kind = update::install_kind();
                let how = match kind {
                    InstallKind::Portable { .. } => {
                        "Komando downloads and checks the update, installs it and restarts automatically. Open sessions close."
                    }
                    InstallKind::Installer { all_users: true } => {
                        "Windows asks for administrator rights. Komando closes, installs the update and reopens automatically. Open sessions close."
                    }
                    InstallKind::Installer { all_users: false } => {
                        "Komando downloads and checks the update, closes to install it and reopens automatically. Open sessions close."
                    }
                    InstallKind::Unsupported => manual_update_steps(),
                };
                let control = if kind == InstallKind::Unsupported {
                    let url = release.url.clone();
                    button("update-open", "Open release page", ButtonKind::Secondary, p)
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element()
                } else {
                    button("update-install", "Update and restart", ButtonKind::Primary, p)
                        .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.confirm_update(cx)))
                        .into_any_element()
                };
                (
                    format!("Version {} is available", release.version_text()),
                    format!("You have {}. {how}", update::current_version_text()),
                    p.text_muted,
                    control,
                )
            }
            UpdateState::Downloading { release, done, total } => {
                let done = done.load(Ordering::Relaxed).min(*total);
                let fraction = if *total > 0 { done as f32 / *total as f32 } else { 0. };
                (
                    format!("Downloading {}", release.version_text()),
                    format!("{} of {} MB", mb(done), mb(*total)),
                    p.text_muted,
                    div()
                        .w(px(180.))
                        .child(crate::ui::widgets::progress_bar("update-bar", Some(fraction), 6., p.border, p.brand, cx.reduce_motion()))
                        .into_any_element(),
                )
            }
            UpdateState::Ready(release) => (
                format!("Version {} is ready", release.version_text()),
                "Restart Komando to use it. Open sessions close; connect again after the restart.".into(),
                p.text_muted,
                button("update-restart", "Restart now", ButtonKind::Primary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.confirm_update(cx)))
                    .into_any_element(),
            ),
            UpdateState::Failed(message) => (
                "The update didn't finish".into(),
                message.clone(),
                p.danger,
                button("update-retry", "Try again", ButtonKind::Secondary, p)
                    .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.check_for_updates(false, cx)))
                    .into_any_element(),
            ),
        };
        let notes = match &self.update {
            UpdateState::Available(release) | UpdateState::Downloading { release, .. } | UpdateState::Ready(release) => {
                Some(release.url.clone())
            }
            _ => None,
        };
        let notes_label = if cfg!(windows) { "Release notes and downloads on GitHub" } else { "What's new" };
        let auto = self.settings.check_for_updates && !managed;
        let status_row = div()
            .flex()
            .items_center()
            .gap(px(24.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(label))
                    // Tabular: the download's "12.3 of 45.6 MB" ticks in place.
                    .child(crate::ui::widgets::tabular(div()).text_size(px(12.)).line_height(px(17.)).text_color(hint_color).child(hint))
                    .when_some(notes, |el, url| {
                        el.child(
                            div()
                                .id("update-notes")
                                .role(gpui::Role::Link)
                                .aria_label(notes_label)
                                .tab_index(0)
                                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                                .text_size(px(12.))
                                .text_color(p.brand)
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .on_click(move |_, _, cx| cx.open_url(&url))
                                .child(notes_label),
                        )
                    }),
            )
            // As wide as the widest control (the download's bar), so the button's left edge
            // stays put from "Check for updates" to "Checking…" to "Update and restart".
            .child(div().flex_shrink_0().min_w(px(180.)).flex().justify_end().child(control))
            .into_any_element();
        let auto_row = div()
            .flex()
            .items_center()
            .gap(px(24.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child("Check automatically"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(p.text_muted)
                            .child(UPDATE_CHECK_HINT),
                    ),
            )
            .child(Self::managed_switch(
                managed,
                "update-auto",
                "Check for updates automatically",
                auto,
                p,
                cx,
                |s, on| s.check_for_updates = on,
                Self::save_settings_and_notify,
            ))
            .into_any_element();
        settings::group(p, vec![status_row, auto_row])
    }
}
