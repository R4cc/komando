//! The welcome tour: a short guide in a dialog the first time Komando starts.
//!
//! Start with a host, an import or a local shell. Preferences and the vault are optional.
//! Replaying the tour from Settings → About also covers the minimap and remote desktops.
//! Closing or skipping the tour marks it as seen.
//!
//! It is offered only on a fresh install: once a Vault, a Project or a Host exists, Komando was
//! already in use, and the tour is marked as seen without being shown.

use super::*;
use super::settings::group;
use super::vault::{field_note, no_recovery_warning};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Welcome,
    Essentials,
    Vault,
    Minimap,
    RemoteDesktop,
    Sessions,
}

/// The welcome tour's height on every step (as the tabbed forms do).
const TOUR_HEIGHT: f32 = 600.;

impl Step {
    fn sequence(replay: bool) -> &'static [Self] {
        if replay {
            &[Self::Welcome, Self::Essentials, Self::Vault, Self::Minimap, Self::RemoteDesktop, Self::Sessions]
        } else {
            &[Self::Welcome, Self::Essentials, Self::Vault, Self::Sessions]
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Welcome => "square-terminal",
            Self::Essentials => "settings-2",
            Self::Vault => "lock-keyhole",
            Self::Minimap => "map",
            Self::RemoteDesktop => "monitor",
            Self::Sessions => "sparkles",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Welcome => "Welcome to Komando",
            Self::Essentials => "Your preferences",
            Self::Vault => "Save passwords and keys",
            Self::Minimap => "Find your place in long output",
            Self::RemoteDesktop => "Open a remote desktop",
            Self::Sessions => "Working in a session",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Welcome => "Open a terminal here or connect to a remote computer. Choose Next to review your settings first.",
            Self::Essentials => "Changes take effect right away. You can adjust them later in Settings.",
            Self::Vault => "Saving passwords and keys is optional. Komando encrypts them in a vault on this computer.",
            Self::Minimap => "The minimap shows a small copy of your terminal output along the right edge.",
            Self::RemoteDesktop => "If a host supports RDP or VNC, you can open its desktop in a tab next to the terminal.",
            Self::Sessions => "Projects group your hosts in the sidebar. Click a host to connect, then use its tabs to switch sessions.",
        }
    }
}

/// Where the tour is, and its master password fields.
pub(super) struct Tour {
    steps: &'static [Step],
    step: usize,
    password: Entity<InputState>,
    confirm: Entity<InputState>,
    error: Option<String>,
}

/// The usage ping's switch, in the usage question after the tour and in Settings →
/// Security & privacy (see `crate::usage`).
pub(super) const USAGE_PING_LABEL: &str = "Share usage statistics";

/// What the usage ping sends, under its switch.
pub(super) const USAGE_PING_HINT: &str =
    "If enabled, Komando sends its version and your operating system to Aptabase once a day. \
     Aptabase estimates your country and region from your IP address.";

/// What it leaves out, below `USAGE_PING_HINT`.
pub(super) const USAGE_PING_LEFT_OUT: &str =
    "Usage statistics exclude terminal commands and output, credentials, hosts and persistent device IDs.";

/// What Komando sends and keeps, linked below the usage ping's switch.
pub(super) const PRIVACY_URL: &str = "https://github.com/R4cc/komando/blob/main/docs/privacy.md";

/// The question after the first tour: share usage statistics or not. Off until switched on;
/// nothing changes until confirmed, and closing it any other way leaves the ping off.
pub(super) struct UsageConsent {
    share: bool,
    /// What the tour was closed to show, shown once this is answered.
    then: TourThen,
}

/// Lock-after choices offered in the first tour: a shorter list than Settings → Vault's.
const TOUR_AUTO_LOCK: [(u32, &str); 5] = [(15, "15 min"), (60, "1 h"), (8 * 60, "8 h"), (24 * 60, "1 day"), (0, "Until restart")];

/// Whether this start should show the tour: never seen, and nothing set up yet. `None` means
/// Komando was used before this version introduced the tour, so it is only marked as seen.
pub(super) fn should_offer(settings: &Settings, library: &Library, vault_exists: bool) -> Option<bool> {
    if settings.onboarded {
        return Some(false);
    }
    if vault_exists || !library.projects.is_empty() || !library.hosts.is_empty() {
        return None;
    }
    Some(true)
}

/// The lock-after choices `steps`' tour offers. Replayed, it offers all of Settings → Vault's: the
/// one in use may be any of them, and must show as picked.
fn tour_auto_lock(steps: &[Step]) -> &'static [(u32, &'static str)] {
    if steps == Step::sequence(true) { &super::vault_page::AUTO_LOCK_CHOICES } else { &TOUR_AUTO_LOCK }
}

impl Workspace {
    /// Open the tour at its first step: on the first start, or from Settings → About.
    pub(super) fn start_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("New master password"));
        let confirm = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Repeat master password"));
        for input in [&password, &confirm] {
            let sub = cx.subscribe_entered(input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.tour_create_vault(window, cx),
                    // Typing again answers the complaint.
                    InputEvent::Change => {
                        if let Some(tour) = this.tour_mut()
                            && tour.error.take().is_some()
                        {
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            });
            self._subscriptions.push(sub);
        }
        self.w.unlock = None;
        let steps = Step::sequence(self.settings.onboarded);
        self.w.overlay = Some(Overlay::Tour(Tour { steps, step: 0, password, confirm, error: None }));
        window.focus(&self.w.focus, cx);
        cx.notify();
    }

    /// The tour was closed, finished or skipped: don't offer it again. True the first time,
    /// when the usage question follows (see `ask_usage_consent`), unless a policy answers it.
    pub(super) fn tour_closed(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.onboarded {
            return false;
        }
        self.settings.onboarded = true;
        self.save_settings(cx);
        !crate::policy::current().disable_usage_statistics
    }

    /// Ask whether to share usage statistics, with the switch off.
    pub(super) fn ask_usage_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.w.overlay = Some(Overlay::UsageConsent(UsageConsent { share: false, then: TourThen::Nothing }));
        window.focus(&self.w.focus, cx);
        cx.notify();
    }

    /// Keep the choice and send today's ping if it is on.
    fn finish_usage_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::UsageConsent(consent)) = &self.w.overlay else { return };
        self.settings.usage_ping = consent.share;
        self.save_settings(cx);
        self.send_usage_ping(cx);
        self.close_overlay(window, cx);
    }

    /// The usage question closed: show what the tour was closed to show.
    pub(super) fn usage_consent_closed(&mut self, consent: UsageConsent, window: &mut Window, cx: &mut Context<Self>) {
        self.tour_then(consent.then, window, cx);
    }

    fn tour_mut(&mut self) -> Option<&mut Tour> {
        match self.w.overlay.as_mut() {
            Some(Overlay::Tour(tour)) => Some(tour),
            _ => None,
        }
    }

    fn tour_go(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) {
        let needs_password = !self.vault_exists;
        let Some(tour) = self.tour_mut() else { return };
        tour.step = step.min(tour.steps.len() - 1);
        tour.error = None;
        if tour.steps[tour.step] == Step::Vault && needs_password {
            let password = tour.password.clone();
            password.update(cx, |input, cx| input.focus(window, cx));
        } else {
            window.focus(&self.w.focus, cx);
        }
        cx.notify();
    }

    /// Close the tour, then open a Settings page or a form when asked to.
    fn tour_finish(&mut self, then: TourThen, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        // After the first tour the usage question comes first, and this once it is answered.
        if let Some(Overlay::UsageConsent(consent)) = self.w.overlay.as_mut() {
            consent.then = then;
            return;
        }
        self.tour_then(then, window, cx);
    }

    fn tour_then(&mut self, then: TourThen, window: &mut Window, cx: &mut Context<Self>) {
        match then {
            TourThen::Nothing => {}
            TourThen::Settings(section) => self.open_settings(section, window, cx),
            TourThen::AddConnection => {
                self.close_settings(window, cx);
                self.open_new_host(String::new(), window, cx);
            }
        }
    }

    fn tour_create_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Vault::exists(&self.data_dir) {
            self.vault_exists = true;
            cx.notify();
            return;
        }
        let Some((password_input, confirm_input)) = self.tour_mut().map(|t| (t.password.clone(), t.confirm.clone())) else { return };
        let password = password_input.read(cx).value().to_string();
        let confirm = confirm_input.read(cx).value().to_string();
        let result = if password != confirm {
            Err(anyhow::anyhow!("The two passwords don't match."))
        } else {
            Vault::create(&self.data_dir, &password)
        };
        match result {
            Ok(vault) => {
                // Don't keep the password in the fields once it has done its job.
                for input in [password_input, confirm_input] {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                if let Some(tour) = self.tour_mut() {
                    tour.error = None;
                }
                self.vault = Some(vault);
                self.vault_exists = true;
                self.last_activity = SystemTime::now();
                self.sync_remembered_unlock_with_notice(cx);
                window.focus(&self.w.focus, cx);
            }
            Err(err) => {
                if let Some(tour) = self.tour_mut() {
                    tour.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn render_tour(&self, tour: &Tour, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let step = tour.steps[tour.step];
        let count = tour.steps.len();
        let last = tour.step + 1 == count;

        let header = div()
            .flex()
            .items_start()
            .gap(px(14.))
            .px(px(28.))
            .pt(px(24.))
            .pb(px(14.))
            // Room for the dialog's close button.
            .pr(px(52.))
            .child(badge(step.icon(), p.brand, 40.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(step.title()))
                    .child(div().text_size(px(13.)).line_height(px(19.)).text_color(p.text_muted).child(step.subtitle())),
            );

        let body = match step {
            Step::Welcome => self.tour_welcome(p, cx),
            Step::Essentials => self.tour_essentials(p, cx),
            Step::Vault => self.tour_vault(tour, p, cx),
            Step::Minimap => self.tour_minimap(p, cx),
            Step::RemoteDesktop => self.tour_remote_desktop(p),
            Step::Sessions => self.tour_sessions(p, cx),
        };

        // One dot per step; the current one is a longer bar. A click goes to that step. Each dot
        // sits in a larger invisible target, which also spaces the dots 6px apart.
        let dots = div().flex_none().flex().justify_center().items_center().children((0..count).map(|i| {
            let current = i == tour.step;
            div()
                .id(("tour-dot", i))
                .group("tour-dot")
                .role(gpui::Role::Button)
                .aria_label(format!("Step {}: {}", i + 1, tour.steps[i].title()))
                .px(px(3.))
                .py(px(9.))
                .rounded_full()
                .cursor_pointer()
                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.tour_go(i, window, cx)))
                .child(
                    div()
                        .h(px(6.))
                        .w(px(if current { 20. } else { 6. }))
                        .rounded_full()
                        .bg(if current { p.brand } else if i < tour.step { p.brand.opacity(0.45) } else { p.border })
                        .group_hover("tour-dot", |s| s.opacity(0.8)),
                )
        }));

        let creating = step == Step::Vault && !self.vault_exists;
        let back = (tour.step > 0).then(|| {
            let to = tour.step - 1;
            button("tour-back", "Back", ButtonKind::Ghost, p)
                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.tour_go(to, window, cx)))
        });
        let next_step = tour.step + 1;
        let primary = if creating {
            button("tour-create-vault", "Create vault", ButtonKind::Primary, p)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.tour_create_vault(window, cx)))
        } else if last {
            button("tour-done", "Finish tour", ButtonKind::Primary, p)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::Nothing, window, cx)))
        } else {
            icon_text_button("tour-next", "arrow-right", "Next", ButtonKind::Primary, p)
                .flex_row_reverse()
                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.tour_go(next_step, window, cx)))
        };
        // Creating a vault is optional: Komando asks for one when something first needs it.
        let later = creating.then(|| {
            button("tour-vault-later", "Not now", ButtonKind::Ghost, p)
                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.tour_go(next_step, window, cx)))
        });
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(14.))
            .border_t_1()
            .border_color(p.border)
            // Two equal sides keep the dots centered, and each side fits its widest step's
            // buttons (Back, Not now and Create vault).
            .child(
                div().flex_1().min_w_0().flex().child(
                    button("tour-skip", if last { "Close" } else { "Skip tour" }, ButtonKind::Ghost, p)
                        .ml(px(-6.))
                        .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::Nothing, window, cx))),
                ),
            )
            .child(dots)
            .child(div().flex_1().min_w_0().flex().justify_end().gap(px(8.)).children(back).children(later).child(primary));

        div()
            .id("tour")
            .role(gpui::Role::Dialog)
            .aria_label("Welcome tour")
            .tab_group()
            .w(px(640.))
            // One height on every step, so Next and Back stay put; a shorter window shrinks it
            // and the step scrolls.
            .h(px(TOUR_HEIGHT))
            .flex_shrink(1.)
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            // The body clips what it scrolls, so its top padding leaves room for the focus ring
            // of a field at the top.
            .child(div().id(("tour-body", tour.step)).flex_1().min_h_0().overflow_y_scroll().px(px(28.)).pt(px(4.)).pb(px(24.)).child(body))
            .child(footer)
            .into_any_element()
    }

    pub(super) fn render_usage_consent(&self, consent: &UsageConsent, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let share = consent.share;
        let toggle = switch("usage-consent-share".into(), USAGE_PING_LABEL, share, p).on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
            if let Some(Overlay::UsageConsent(consent)) = this.w.overlay.as_mut() {
                consent.share = !share;
                cx.notify();
            }
        }));
        let rule = || div().mx(px(24.)).h(px(1.)).bg(p.border);
        let header = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(24.))
            .pt(px(22.))
            .pb(px(18.))
            // Room for the dialog's close button.
            .pr(px(52.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon_el("chart-no-axes-column", 18., p.text))
                    .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("Help improve Komando")),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(p.text_muted)
                    .child("Sharing is off by default. Usage statistics help us estimate how many people use Komando on each platform."),
            );
        let privacy = div()
            .id("usage-consent-privacy")
            .role(gpui::Role::Link)
            .aria_label("Privacy policy")
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
            .text_size(px(12.))
            .text_color(p.text_muted)
            .underline()
            .cursor_pointer()
            .hover(|s| s.text_color(p.text))
            .on_click(|_: &ClickEvent, _, cx| cx.open_url(PRIVACY_URL))
            .child("Privacy policy");
        let choice = div()
            .flex()
            .items_start()
            .gap(px(16.))
            .px(px(24.))
            .py(px(18.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(USAGE_PING_LABEL))
                    .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(USAGE_PING_HINT))
                    .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(format!(
                        "{USAGE_PING_LEFT_OUT} You can change this in Settings → Security & privacy."
                    )))
                    .child(div().pt(px(4.)).flex().child(privacy)),
            )
            .child(div().flex_shrink_0().child(toggle));
        // Keep the destination clear when a first-run action leads here before opening its page.
        let finish = match consent.then {
            TourThen::AddConnection => "Continue to host setup",
            TourThen::Settings(SettingsSection::Import) => "Continue to import",
            _ => "Finish setup",
        };
        let footer = div().flex().justify_end().px(px(24.)).py(px(14.)).child(
            button("usage-consent-finish", finish, ButtonKind::Secondary, p)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.finish_usage_consent(window, cx))),
        );
        div()
            .id("usage-consent")
            .role(gpui::Role::Dialog)
            .aria_label("Help improve Komando")
            .tab_group()
            .w(px(520.))
            .flex()
            .flex_col()
            .child(header)
            .child(rule())
            .child(choice)
            .child(rule())
            .child(footer)
            .into_any_element()
    }

    fn tour_essentials(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.settings;
        let app = s.app_theme;
        let theme = segmented(
            "tour-theme",
            &[("Dark", app == AppThemeSetting::Dark), ("Light", app == AppThemeSetting::Light), ("System", app == AppThemeSetting::System)],
            p,
            cx,
            |this, i, window, cx| {
                this.set_app_theme([AppThemeSetting::Dark, AppThemeSetting::Light, AppThemeSetting::System][i], window, cx);
            },
        );
        let policy = crate::policy::current();
        let history = self.keeps_command_history();
        let putty = s.pointer.putty_style();
        let paste = s.pointer.confirm_multiline_paste;
        let tray = s.minimize_to_tray;
        let updates = s.check_for_updates && !policy.disable_updates;
        let mut rows = vec![
            tour_row(
                p,
                "palette",
                "Theme",
                "Choose dark or light, or match your system.",
                theme,
            ),
            tour_row(
                p,
                "scroll-text",
                "Keep command history",
                "Save SSH commands in plain text on this computer. Right-click a host to see its history.",
                Self::managed_switch(
                    policy.disable_command_history,
                    "tour-history",
                    "Keep command history",
                    history,
                    p,
                    cx,
                    |s, on| s.command_history = on,
                    Self::apply_terminal_settings,
                ),
            ),
            tour_row(
                p,
                "clipboard-paste",
                "Copy on select, paste on right-click",
                "Ctrl+Shift+C and Ctrl+Shift+V work with either setting.",
                Self::setting_switch(
                    "tour-putty",
                    "Copy on select, paste on right-click",
                    putty,
                    p,
                    cx,
                    |s, on| s.pointer.set_putty_style(on),
                    Self::apply_terminal_settings,
                ),
            ),
            tour_row(
                p,
                "triangle-alert",
                "Ask before pasting several lines",
                "Review the text first. Each line could run as a separate command.",
                Self::setting_switch(
                    "tour-paste",
                    "Ask before pasting several lines",
                    paste,
                    p,
                    cx,
                    |s, on| s.pointer.confirm_multiline_paste = on,
                    Self::apply_terminal_settings,
                ),
            ),
            if matches!(self.update, UpdateState::Store) {
                tour_row(p, "refresh-cw", "Updates", super::updates::STORE_UPDATE_HINT, div().into_any_element())
            } else {
                tour_row(
                    p,
                    "refresh-cw",
                    "Check for updates",
                    super::updates::UPDATE_CHECK_HINT,
                    Self::managed_switch(
                        policy.disable_updates,
                        "tour-updates",
                        "Check for updates",
                        updates,
                        p,
                        cx,
                        |s, on| s.check_for_updates = on,
                        Self::save_settings_and_notify,
                    ),
                )
            },
        ];
        // Leave the Windows tray preference for the full tour and Settings → General.
        if cfg!(windows) && self.settings.onboarded {
            rows.insert(
                4,
                tour_row(
                    p,
                    "minimize-2",
                    "Minimize to tray",
                    "When minimized, Komando moves to the notification area. Sessions stay connected.",
                    Self::setting_switch(
                        "tour-tray",
                        "Minimize to tray",
                        tray,
                        p,
                        cx,
                        |s, on| s.minimize_to_tray = on,
                        Self::apply_minimize_to_tray,
                    ),
                ),
            );
        }
        group(p, rows)
    }

    fn tour_vault(&self, tour: &Tour, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let auto_lock = self.auto_lock_choice("tour-auto-lock", tour_auto_lock(tour.steps), p, cx);
        let auto_lock = group(
            p,
            vec![
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(tour_text(
                        p,
                        "Lock the vault after",
                        "Choose how long the vault stays unlocked while idle. Sessions stay connected when it locks.",
                    ))
                    .child(div().flex().child(auto_lock))
                    .into_any_element(),
            ],
        );

        let state = if self.vault_exists {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(16.))
                .py(px(14.))
                .rounded(p.corner(12.))
                .bg(p.success.opacity(0.1))
                .border_1()
                .border_color(p.success.opacity(0.35))
                .child(icon_el("circle-check-big", 20., p.success))
                .child(tour_text(
                    p,
                    "Your vault is ready",
                    "Choose “Remember for this host” when you sign in to save an SSH password. Ctrl+Shift+L locks the vault.",
                ))
                .into_any_element()
        } else {
            let hint = || field_note("key-round", super::vault::MASTER_PASSWORD_HINT, p.text_muted);
            // A shorter error keeps the hint's room, so it doesn't move what is below.
            let message = match &tour.error {
                Some(error) => super::forms::in_room_of([hint().into_any_element()], field_note("circle-alert", error.clone(), p.danger)),
                None => hint(),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(div().px(px(3.)).child(password_input(&tour.password, p)))
                .child(div().px(px(3.)).child(password_input(&tour.confirm, p)))
                .child(message)
                .child(no_recovery_warning(p))
                .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(
                    "Choose “Not now” to set up the vault the first time you save a password or key.",
                ))
                .into_any_element()
        };
        div().flex().flex_col().gap(px(16.)).child(state).child(auto_lock).into_any_element()
    }

    fn tour_welcome(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let path = |icon: &str, name: &str, about: &str| {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().pt(px(2.)).child(badge(icon, p.brand, 30.)))
                .child(tour_text(p, name, about))
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(group(
                p,
                vec![
                    path(
                        "server",
                        "Connect to a remote computer",
                        "Choose Add host, then enter a name and the computer's address. Click the saved host in the sidebar to connect.",
                    ),
                    path(
                        "import",
                        "Import saved hosts",
                        "Import from your SSH config, another client or a shared project. Review the hosts before saving. Passwords and keys stay behind.",
                    ),
                    path(
                        "square-terminal",
                        "Work on this computer",
                        "Choose Skip tour, then open a local shell from the sidebar to run commands on this computer.",
                    ),
                ],
            ))
            .child(self.tour_actions(p, cx))
            .into_any_element()
    }

    fn tour_minimap(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.minimap;
        let placement = self.settings.minimap_placement;
        let placement_choice = Self::setting_choice(
            "tour-minimap-placement",
            &settings::MINIMAP_PLACEMENTS,
            placement,
            p,
            cx,
            |s, placement| s.minimap_placement = placement,
            Self::apply_terminal_settings,
        );
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(minimap_preview(p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(p.text_muted)
                    .child(bullet(p, "Click a colored line to jump to it, or drag the box to scroll."))
                    .child(bullet(p, "Press Ctrl+Shift+F to search. The minimap marks the matching lines.")),
            )
            .child(group(
                p,
                vec![
                    tour_row(
                        p,
                        "map",
                        "Minimap",
                        "Show an overview when there's enough output to scroll.",
                        Self::setting_switch("tour-minimap", "Minimap", on, p, cx, |s, on| s.minimap = on, Self::apply_terminal_settings),
                    ),
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .when(!on, |el| el.opacity(0.5))
                        .child(tour_text(
                            p,
                            "Minimap placement",
                            "Keep it beside the output, or show it over the output when you hover at the right edge.",
                        ))
                        .child(div().flex().child(placement_choice))
                        .into_any_element(),
                ],
            ))
            .into_any_element()
    }

    fn tour_remote_desktop(&self, p: AppPalette) -> AnyElement {
        let step = |n: usize, title: &str, about: &str| {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(24.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(p.brand_soft)
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.active_text)
                        .child(n.to_string()),
                )
                .child(tour_text(p, title, about))
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(desktop_preview(p))
            .child(group(
                p,
                vec![
                    step(
                        1,
                        "Choose RDP or VNC",
                        "Click + beside the host's tabs and choose “Set up RDP…” or “Set up VNC…”.",
                    ),
                    step(
                        2,
                        "Check the connection settings",
                        "Check the port and choose a direct connection or SSH. Komando saves any password you enter here in the vault.",
                    ),
                    step(
                        3,
                        "Open the desktop",
                        "Save your settings, then click the RDP or VNC tab. Drag the tab out to open it in a separate window.",
                    ),
                ],
            ))
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(
                "Use the toolbar above the desktop to change the zoom or enter full screen.",
            ))
            .into_any_element()
    }

    fn tour_sessions(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        // Two columns of plain entries, spaced apart rather than boxed: 2 × 284 + 16 fills the
        // 584px between the tour's side padding.
        let tip = |icon: &str, title: &str, keys: Option<&str>, about: &str| {
            div()
                .w(px(284.))
                .flex()
                .items_start()
                .gap(px(10.))
                .child(div().pt(px(1.)).child(icon_el(icon, 16., p.brand)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().text_size(px(13.)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(title.to_string()))
                                .children(keys.map(|keys| kbd(keys, p))),
                        )
                        .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(about.to_string())),
                )
        };
        let tips = div()
            .flex()
            .flex_wrap()
            .gap_x(px(16.))
            .gap_y(px(18.))
            .child(tip("search", "Quick connect", Some("Ctrl+Shift+K"), "Type part of a host or shell name, then press Enter."))
            .child(tip("folder-tree", "Files", Some("Ctrl+Shift+E"), "Switch between the SSH terminal and the file browser."))
            .child(tip("map", "Find text", Some("Ctrl+Shift+F"), "Search terminal output. The minimap marks matching lines."))
            .child(tip("columns-2", "Split view", None, "Drag a host or tab onto the terminal to see two sessions side by side."));
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(tips)
            .child(self.tour_actions(p, cx))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(p.text_muted)
                    .child("The full tour in Settings → About also shows how to use the minimap and set up a remote desktop."),
            )
            .into_any_element()
    }

    fn tour_actions(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                icon_text_button("tour-add-host", "plus", "Add host", ButtonKind::Secondary, p).on_click(cx.listener_in(
                    |this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::AddConnection, window, cx),
                )),
            )
            .child(
                icon_text_button("tour-import", "import", "Import hosts", ButtonKind::Secondary, p).on_click(cx.listener_in(
                    |this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::Settings(SettingsSection::Import), window, cx),
                )),
            )
            .into_any_element()
    }
}

/// What to show once the tour closes.
pub(super) enum TourThen {
    Nothing,
    Settings(SettingsSection),
    AddConnection,
}

/// A label with its explanation below.
fn tour_text(p: AppPalette, label: &str, hint: &str) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(div().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(label.to_string()))
        .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(hint.to_string()))
}

/// An icon, label and explanation on the left, the control on the right.
fn tour_row(p: AppPalette, icon: &str, label: &str, hint: &str, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .child(div().flex_shrink_0().child(icon_el(icon, 16., p.text_muted)))
        .child(tour_text(p, label, hint))
        .child(div().flex_shrink_0().pl(px(10.)).child(control))
        .into_any_element()
}

fn bullet(p: AppPalette, text: &str) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .child(div().flex_shrink_0().mt(px(7.)).size(px(4.)).rounded_full().bg(p.brand))
        .child(div().flex_1().min_w_0().child(text.to_string()))
}

/// Terminal output with a minimap beside it, drawn with plain shapes: lines of log output on
/// the left, the same kind of lines as colored stripes on the right, and the box over the part
/// that's on screen.
fn minimap_preview(p: AppPalette) -> AnyElement {
    // (text, color): None is ordinary output.
    let error = Some(p.danger);
    let ok = Some(p.success);
    let lines: [(&str, Option<Hsla>); 7] = [
        ("$ journalctl -u nginx --since today", Some(p.brand)),
        ("09:12:01 web01 nginx[812]: Started nginx", ok),
        ("09:14:22 web01 nginx[812]: GET /health 200", None),
        ("09:15:03 web01 nginx[812]: upstream timed out", error),
        ("09:15:04 web01 nginx[812]: GET /api/orders 504", error),
        ("09:16:40 web01 nginx[812]: GET /health 200", None),
        ("09:17:12 web01 nginx[812]: GET /static/app.js 200", None),
    ];
    let text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .p(px(12.))
        .font_family(p.mono_family)
        .text_size(px(11.5))
        .children(lines.iter().map(|(line, color)| {
            div().truncate().text_color(color.unwrap_or(p.text_muted)).child(line.to_string())
        }));
    // A fixed pattern of stripe widths and colors, so it looks like real output.
    const PATTERN: [(u8, u8); 18] = [
        (34, 1), (26, 2), (40, 0), (31, 0), (22, 3), (38, 3), (29, 0), (44, 0), (18, 0),
        (36, 2), (27, 0), (41, 0), (24, 3), (33, 0), (39, 0), (20, 1), (30, 0), (43, 0),
    ];
    let stripes = (0..48).map(|i| {
        let (width, kind) = PATTERN[(i * 7) % PATTERN.len()];
        let color = match kind {
            1 => p.brand,
            2 => p.success,
            3 => p.danger,
            _ => p.text_muted.opacity(0.55),
        };
        div().h(px(2.)).w(px(width as f32)).bg(color)
    });
    let minimap = div()
        .relative()
        .flex_shrink_0()
        .w(px(68.))
        .h_full()
        .border_l_1()
        .border_color(p.border)
        .px(px(8.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .children(stripes)
        // The part on screen.
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(58.))
                .h(px(44.))
                .bg(p.text.opacity(0.08))
                .border_y_1()
                .border_color(p.text.opacity(0.2)),
        );
    div()
        .h(px(160.))
        .flex()
        .rounded(p.corner(10.))
        .border_1()
        .border_color(p.border)
        .bg(p.background)
        .overflow_hidden()
        .child(text)
        .child(minimap)
        .into_any_element()
}

/// A host's title bar with its Terminal, RDP and VNC buttons above a desktop, drawn with plain
/// shapes.
fn desktop_preview(p: AppPalette) -> AnyElement {
    let chip = |icon: &str, label: &str, active: bool| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(10.))
            .rounded(p.corner(6.))
            .text_size(px(12.))
            .font_weight(crate::theme::MEDIUM)
            .text_color(if active { p.active_text } else { p.text_muted })
            .when(active, |el| el.bg(p.brand_soft))
            .child(icon_el(icon, 13., if active { p.active_text } else { p.text_muted }))
            .child(label.to_string())
    };
    let bar = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .h(px(38.))
        .border_b_1()
        .border_color(p.border)
        .child(icon_el("server", 14., p.brand))
        .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("win-app01"))
        .child(div().flex_1())
        .child(chip("square-terminal", "Terminal", false))
        .child(chip("monitor", "RDP", true))
        .child(chip("monitor", "VNC", false));
    // A desktop: a wallpaper with a window and a taskbar.
    let desktop = div()
        .flex_1()
        .relative()
        .bg(p.brand.opacity(0.18))
        .child(
            div()
                .absolute()
                .top(px(16.))
                .left(px(28.))
                .w(px(190.))
                .h(px(72.))
                .rounded(p.corner(6.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(div().h(px(14.)).border_b_1().border_color(p.border).bg(p.muted)),
        )
        .child(
            div()
                .absolute()
                .top(px(34.))
                .left(px(250.))
                .w(px(150.))
                .h(px(60.))
                .rounded(p.corner(6.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(div().h(px(14.)).border_b_1().border_color(p.border).bg(p.muted)),
        )
        .child(div().absolute().left_0().right_0().bottom_0().h(px(14.)).bg(p.surface.opacity(0.9)));
    div()
        .h(px(160.))
        .flex()
        .flex_col()
        .rounded(p.corner(10.))
        .border_1()
        .border_color(p.border)
        .bg(p.background)
        .overflow_hidden()
        .child(bar)
        .child(desktop)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_install_gets_the_tour() {
        assert_eq!(should_offer(&Settings::default(), &Library::default(), false), Some(true));
    }

    #[test]
    fn the_first_tour_leads_with_connections_and_saves_detailed_guides_for_replay() {
        use Step::*;
        assert_eq!(Step::sequence(false), [Welcome, Essentials, Vault, Sessions]);
        assert_eq!(Step::sequence(true), [Welcome, Essentials, Vault, Minimap, RemoteDesktop, Sessions]);
    }

    /// Settings → Vault's "30 min" has a button to show as picked.
    #[test]
    fn a_replayed_tour_offers_every_lock_time_the_settings_do() {
        let times = |replay| tour_auto_lock(Step::sequence(replay)).iter().map(|(minutes, _)| *minutes).collect::<Vec<_>>();
        assert_eq!(times(true), super::super::vault_page::AUTO_LOCK_CHOICES.map(|(minutes, _)| minutes));
        assert!(times(false).contains(&Settings::default().auto_lock_minutes));
    }

    #[test]
    fn a_tour_seen_once_is_not_offered_again() {
        let settings = Settings { onboarded: true, ..Settings::default() };
        assert_eq!(should_offer(&settings, &Library::default(), false), Some(false));
    }

    #[test]
    fn an_install_already_in_use_skips_the_tour() {
        assert_eq!(should_offer(&Settings::default(), &Library::default(), true), None);
        let mut library = Library::default();
        library.projects.push(Project::new("Atlas", "blue", "server"));
        assert_eq!(should_offer(&Settings::default(), &library, false), None);
    }

    #[test]
    fn usage_statistics_are_off_by_default() {
        assert!(!Settings::default().usage_ping);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod usage_consent_tests {
    use super::*;
    use gpui::WindowOptions;

    /// Run `check` on a fresh install's Workspace in a headless window, then quit.
    fn on_a_fresh_install(check: impl FnOnce(&mut Workspace, &std::path::Path, &mut Window, &mut Context<Workspace>) + 'static) {
        let dir = std::env::temp_dir().join(format!("komando-usage-consent-{}", uuid::Uuid::new_v4()));
        // A first run, without reaching for GitHub.
        Settings { check_for_updates: false, ..Settings::default() }.save(&dir).unwrap();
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
                cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_first_tour_is_followed_by_the_question_with_sharing_off() {
        on_a_fresh_install(|this, dir, window, cx| {
            this.start_tour(window, cx);
            this.tour_finish(TourThen::Settings(SettingsSection::Import), window, cx);
            let Some(Overlay::UsageConsent(consent)) = &this.w.overlay else { panic!("no usage question") };
            assert!(!consent.share, "the switch starts off");
            assert!(this.settings.onboarded && !this.settings.usage_ping);
            assert!(!matches!(this.w.page, Page::Settings(_)), "what the tour asked for waits for the answer");

            if let Some(Overlay::UsageConsent(consent)) = this.w.overlay.as_mut() {
                consent.share = true;
            }
            this.finish_usage_consent(window, cx);
            assert!(this.w.overlay.is_none());
            assert!(this.settings.usage_ping);
            assert!(Settings::load(dir).0.usage_ping, "the choice is saved");
            assert!(matches!(this.w.page, Page::Settings(SettingsSection::Import)));
        });
    }

    #[test]
    fn typing_clears_the_tours_password_error() {
        // Typing in either field.
        for second in [false, true] {
            let checked = std::rc::Rc::new(std::cell::Cell::new(false));
            let done = checked.clone();
            on_a_fresh_install(move |this, _, window, cx| {
                this.start_tour(window, cx);
                this.tour_create_vault(window, cx);
                let tour = this.tour_mut().unwrap();
                assert_eq!(tour.error.as_deref(), Some("The master password needs at least 8 characters."));
                let input = if second { tour.confirm.clone() } else { tour.password.clone() };
                input.update(cx, |_, cx| cx.emit(InputEvent::Change));
                // Runs after the event has been delivered.
                cx.defer_entered(window, move |this, _, _| {
                    assert_eq!(this.tour_mut().unwrap().error, None);
                    done.set(true);
                });
            });
            assert!(checked.get());
        }
    }

    #[test]
    fn add_host_from_the_welcome_step_continues_after_the_usage_question() {
        on_a_fresh_install(|this, dir, window, cx| {
            this.start_tour(window, cx);
            this.tour_finish(TourThen::AddConnection, window, cx);
            assert!(matches!(this.w.overlay, Some(Overlay::UsageConsent(_))));
            this.finish_usage_consent(window, cx);
            assert!(matches!(this.w.overlay, Some(Overlay::HostForm(_))));
            assert!(!Vault::exists(dir));
            assert!(!this.settings.usage_ping);
        });
    }

    #[test]
    fn policies_apply_on_top_of_the_settings() {
        use crate::policy::{Policy, TEST_POLICY};
        TEST_POLICY.set(Policy { disable_updates: true, disable_usage_statistics: true, disable_command_history: true, ..Policy::default() });
        on_a_fresh_install(|this, dir, window, cx| {
            this.settings.command_history = true;
            this.start_tour(window, cx);
            this.tour_finish(TourThen::Settings(SettingsSection::About), window, cx);
            assert!(this.w.overlay.is_none(), "no usage question");
            assert!(matches!(this.w.page, Page::Settings(SettingsSection::About)));
            this.check_for_updates(false, cx);
            assert!(matches!(this.update, super::super::updates::UpdateState::Idle), "GitHub isn't asked");
            assert!(!this.keeps_command_history());
            assert!(Settings::load(dir).0.command_history, "the user's own choice is kept");
        });
        TEST_POLICY.set(Policy::default());
    }

    #[test]
    fn a_policy_limits_how_long_the_vault_stays_unlocked() {
        use crate::policy::{Policy, TEST_POLICY};
        on_a_fresh_install(|this, dir, _, _| {
            assert!(!this.keeps_command_history(), "off unless switched on");
            this.vault = Some(Vault::create(dir, "correct horse").unwrap());
            this.last_activity = SystemTime::now() - Duration::from_secs(20 * 60);
            assert!(!this.idle_past_auto_lock(), "until restart, by default");
            TEST_POLICY.set(Policy { vault_auto_lock_minutes: Some(15), ..Policy::default() });
            assert!(this.idle_past_auto_lock());
            assert_eq!(this.settings.auto_lock_minutes, 0, "the user's own choice is kept");
            this.vault = None;
        });
        TEST_POLICY.set(Policy::default());
    }

    #[test]
    fn closing_the_question_leaves_sharing_off() {
        on_a_fresh_install(|this, dir, window, cx| {
            this.start_tour(window, cx);
            // Skip tour, Escape or ✕.
            this.cancel_overlay(window, cx);
            assert!(matches!(this.w.overlay, Some(Overlay::UsageConsent(_))));
            if let Some(Overlay::UsageConsent(consent)) = this.w.overlay.as_mut() {
                consent.share = true;
            }
            // A switch flipped but not confirmed with "Finish setup" counts for nothing.
            this.cancel_overlay(window, cx);
            assert!(this.w.overlay.is_none());
            assert!(!this.settings.usage_ping);
            assert!(!Settings::load(dir).0.usage_ping);
        });
    }

    #[test]
    fn a_replayed_tour_does_not_ask_again() {
        on_a_fresh_install(|this, _, window, cx| {
            this.settings.onboarded = true;
            this.start_tour(window, cx);
            this.cancel_overlay(window, cx);
            assert!(this.w.overlay.is_none());
        });
    }
}
