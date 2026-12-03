//! The welcome tour: a short guide in a dialog the first time Komando starts.
//!
//! It walks through the settings worth choosing straight away, creates the master password,
//! and shows what is easy to miss: importing from another client, the minimap, remote desktops
//! and a handful of smaller features. Every step can be skipped, and the whole tour too (✕,
//! Escape or "Skip tour"); either way it is not shown again. Settings → About replays it.
//!
//! It is offered only on a fresh install: once a Vault, a Project or a Host exists, Komando was
//! already in use, and the tour is marked as seen without being shown.

use super::*;
use super::settings::group;
use super::vault::{field_note, no_recovery_warning};
use crate::model::MinimapPlacement;

/// The tour's steps, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Essentials,
    Vault,
    Import,
    Minimap,
    RemoteDesktop,
    More,
}

/// The welcome tour's height on every step (as the tabbed forms do).
const TOUR_HEIGHT: f32 = 600.;

impl Step {
    pub(super) const ALL: [Step; 6] =
        [Self::Essentials, Self::Vault, Self::Import, Self::Minimap, Self::RemoteDesktop, Self::More];

    fn icon(self) -> &'static str {
        match self {
            Self::Essentials => "settings-2",
            Self::Vault => "lock-keyhole",
            Self::Import => "import",
            Self::Minimap => "map",
            Self::RemoteDesktop => "monitor",
            Self::More => "sparkles",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Essentials => "Welcome to Komando",
            Self::Vault => "Create your master password",
            Self::Import => "Bring your hosts with you",
            Self::Minimap => "The minimap",
            Self::RemoteDesktop => "Remote desktops over RDP and VNC",
            Self::More => "A few more things",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Essentials => "First, the settings worth choosing right away. Everything here can be changed later in Settings.",
            Self::Vault => "Server passwords, key files and desktop passwords are kept in an encrypted vault on this PC, locked with one master password.",
            Self::Import => "Coming from another SSH client? Import your hosts instead of typing them in again.",
            Self::Minimap => "All of a session's output in miniature, beside the terminal, so you can see where you are and jump anywhere.",
            Self::RemoteDesktop => "A host can have a graphical desktop as well as its terminal, opened right next to it.",
            Self::More => "Smaller things that make everyday work faster.",
        }
    }
}

/// Where the tour is, and its master password fields.
pub(super) struct Tour {
    step: usize,
    password: Entity<InputState>,
    confirm: Entity<InputState>,
    error: Option<String>,
}

/// The usage ping's switch, in the usage question after the tour and in Settings →
/// Security & privacy (see `crate::usage`).
pub(super) const USAGE_PING_LABEL: &str = "Share usage statistics";

/// What the usage ping sends, under its switch.
pub(super) const USAGE_PING_HINT: &str = "Daily usage ping, operating system, app version and approximate location.";

/// What it leaves out, below `USAGE_PING_HINT`.
pub(super) const USAGE_PING_LEFT_OUT: &str = "No terminal commands, credentials, SSH hosts or persistent device identifiers are collected.";

/// What Komando sends and keeps, linked below the usage ping's switch.
pub(super) const PRIVACY_URL: &str = "https://github.com/R4cc/komando/blob/main/docs/privacy.md";

/// The question after the first tour: share usage statistics or not. Off until switched on;
/// nothing changes until "Finish setup", and closing it any other way leaves the ping off.
pub(super) struct UsageConsent {
    share: bool,
    /// What the tour was closed to show, shown once this is answered.
    then: TourThen,
}

/// Lock-after choices offered in the tour: a shorter list than Settings → Vault's.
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

impl Workspace {
    /// Open the tour at its first step: on the first start, or from Settings → About.
    pub(super) fn start_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("New master password"));
        let confirm = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Repeat master password"));
        for input in [&password, &confirm] {
            let sub = cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.tour_create_vault(window, cx);
                }
            });
            self._subscriptions.push(sub);
        }
        self.unlock = None;
        self.overlay = Some(Overlay::Tour(Tour { step: 0, password, confirm, error: None }));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The tour was closed, finished or skipped: don't offer it again. True the first time,
    /// when the usage question follows (see `ask_usage_consent`).
    pub(super) fn tour_closed(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.onboarded {
            return false;
        }
        self.settings.onboarded = true;
        self.save_settings(cx);
        true
    }

    /// Ask whether to share usage statistics, with the switch off.
    pub(super) fn ask_usage_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::UsageConsent(UsageConsent { share: false, then: TourThen::Nothing }));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// "Finish setup": keep the choice, and send today's ping if it is on.
    fn finish_usage_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::UsageConsent(consent)) = &self.overlay else { return };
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
        match self.overlay.as_mut() {
            Some(Overlay::Tour(tour)) => Some(tour),
            _ => None,
        }
    }

    fn tour_go(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) {
        let needs_password = !self.vault_exists;
        let Some(tour) = self.tour_mut() else { return };
        tour.step = step.min(Step::ALL.len() - 1);
        tour.error = None;
        if Step::ALL[tour.step] == Step::Vault && needs_password {
            let password = tour.password.clone();
            password.update(cx, |input, cx| input.focus(window, cx));
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Close the tour, then open a Settings page or a form when asked to.
    fn tour_finish(&mut self, then: TourThen, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        // After the first tour the usage question comes first, and this once it is answered.
        if let Some(Overlay::UsageConsent(consent)) = self.overlay.as_mut() {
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
                window.focus(&self.focus, cx);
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
        let step = Step::ALL[tour.step];
        let count = Step::ALL.len();
        let last = tour.step + 1 == count;

        let header = div()
            .flex()
            .items_start()
            .gap(px(14.))
            .px(px(28.))
            .pt(px(24.))
            .pb(px(18.))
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
                    .child(crate::ui::widgets::eyebrow(&format!("Welcome tour · {} of {count}", tour.step + 1), p.brand, p))
                    .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(step.title()))
                    .child(div().text_size(px(13.)).line_height(px(19.)).text_color(p.text_muted).child(step.subtitle())),
            );

        let body = match step {
            Step::Essentials => self.tour_essentials(p, cx),
            Step::Vault => self.tour_vault(tour, p, cx),
            Step::Import => self.tour_import(p, cx),
            Step::Minimap => self.tour_minimap(p, cx),
            Step::RemoteDesktop => self.tour_remote_desktop(p),
            Step::More => self.tour_more(p, cx),
        };

        // One dot per step; the current one is a longer bar. A click goes to that step. Each dot
        // sits in a larger invisible target, which also spaces the dots 6px apart.
        let dots = div().flex_none().flex().justify_center().items_center().children((0..count).map(|i| {
            let current = i == tour.step;
            div()
                .id(("tour-dot", i))
                .group("tour-dot")
                .role(gpui::Role::Button)
                .aria_label(format!("Step {}: {}", i + 1, Step::ALL[i].title()))
                .px(px(3.))
                .py(px(9.))
                .rounded_full()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.tour_go(i, window, cx)))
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
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.tour_go(to, window, cx)))
        });
        let next_step = tour.step + 1;
        let primary = if creating {
            button("tour-create-vault", "Create vault", ButtonKind::Primary, p)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.tour_create_vault(window, cx)))
        } else if last {
            button("tour-done", "Start using Komando", ButtonKind::Primary, p)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::Nothing, window, cx)))
        } else {
            icon_text_button("tour-next", "arrow-right", "Next", ButtonKind::Primary, p)
                .flex_row_reverse()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.tour_go(next_step, window, cx)))
        };
        // Creating a vault is optional: Komando asks for one when something first needs it.
        let later = creating.then(|| {
            button("tour-vault-later", "Not now", ButtonKind::Ghost, p)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.tour_go(next_step, window, cx)))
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
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::Nothing, window, cx))),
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
            .child(div().id(("tour-body", tour.step)).flex_1().min_h_0().overflow_y_scroll().px(px(28.)).pb(px(24.)).child(body))
            .child(footer)
            .into_any_element()
    }

    pub(super) fn render_usage_consent(&self, consent: &UsageConsent, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let share = consent.share;
        let toggle = switch("usage-consent-share".into(), USAGE_PING_LABEL, share, p).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(Overlay::UsageConsent(consent)) = this.overlay.as_mut() {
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
                    .child("Share limited usage statistics to help us understand how many people use Komando and which platforms to support."),
            );
        let privacy = div()
            .id("usage-consent-privacy")
            .role(gpui::Role::Link)
            .aria_label("Privacy policy")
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
                    .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(format!("{USAGE_PING_LEFT_OUT} You can change this preference at any time in Settings.")))
                    .child(div().pt(px(4.)).flex().child(privacy)),
            )
            .child(div().flex_shrink_0().child(toggle));
        let footer = div().flex().justify_end().px(px(24.)).py(px(14.)).child(
            button("usage-consent-finish", "Finish setup", ButtonKind::Secondary, p)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.finish_usage_consent(window, cx))),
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
        let history = s.command_history;
        let putty = s.pointer.putty_style();
        let paste = s.pointer.confirm_multiline_paste;
        let tray = s.minimize_to_tray;
        let updates = s.check_for_updates;
        let mut rows = vec![
            tour_row(
                p,
                "palette",
                "Theme",
                if cfg!(windows) {
                    "Dark, light, or follow Windows. More themes in Settings → Appearance."
                } else {
                    "Dark, light, or follow the system. More themes in Settings → Appearance."
                },
                theme,
            ),
            tour_row(
                p,
                "scroll-text",
                "Keep command history",
                "Saves the commands you type in each host's sessions on this PC, with their date, time and address: your own record of what you ran where. Stored in plain text. Right-click a host to see it.",
                Self::setting_switch("tour-history", "Keep command history", history, p, cx, |s, on| s.command_history = on, Self::apply_terminal_settings),
            ),
            tour_row(
                p,
                "clipboard-paste",
                "Copy on select, paste on right-click",
                "As in PuTTY: selecting text copies it, a right-click pastes. Off, use Ctrl+Shift+C and Ctrl+Shift+V.",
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
                "A pasted block runs line by line on the server. Komando shows it to you first.",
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
            tour_row(
                p,
                "refresh-cw",
                "Check for updates",
                super::updates::UPDATE_CHECK_HINT,
                Self::setting_switch("tour-updates", "Check for updates", updates, p, cx, |s, on| s.check_for_updates = on, Self::save_settings_and_notify),
            ),
        ];
        // The tray icon is Windows only (see `Settings` → Behavior).
        if cfg!(windows) {
            rows.insert(
                4,
                tour_row(
                    p,
                    "minimize-2",
                    "Minimize to tray",
                    "A minimized Komando leaves the taskbar and waits in the notification area, sessions still connected.",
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
        let minutes = self.settings.auto_lock_minutes;
        let auto_lock =
            Self::setting_choice("tour-auto-lock", &TOUR_AUTO_LOCK, minutes, p, cx, |s, minutes| s.auto_lock_minutes = minutes, Self::save_auto_lock);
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
                        "How long the vault stays unlocked without use. Open sessions stay connected when it locks.",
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
                    "Tick \"Remember\" when Komando asks for a server's password, and it is saved here. Lock it any time with Ctrl+Shift+L.",
                ))
                .into_any_element()
        } else {
            let message = match &tour.error {
                Some(error) => field_note("circle-alert", error.clone(), p.danger),
                None => field_note("key-round", super::vault::MASTER_PASSWORD_HINT, p.text_muted),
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
                    "Not now? Komando asks for one the first time it saves a password or key.",
                ))
                .into_any_element()
        };
        div().flex().flex_col().gap(px(16.)).child(state).child(auto_lock).into_any_element()
    }

    fn tour_import(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let source = |icon: &str, name: &str, about: &str| {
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
                    source(
                        "app:tabby",
                        "Tabby",
                        "SSH and Telnet hosts with their names, addresses, ports, users, icons and login scripts. Tabby's groups become projects.",
                    ),
                    source(
                        "app:mobaxterm",
                        "MobaXterm",
                        "SSH, Telnet, FTP, RDP and VNC hosts with their names, addresses, ports and users. MobaXterm's folders become projects.",
                    ),
                    source(
                        "folder-input",
                        "A shared project file",
                        "A .komando file a colleague made with Share project…: a project and its hosts, without passwords.",
                    ),
                ],
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        icon_text_button("tour-open-import", "import", "Import hosts now", ButtonKind::Primary, p).on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.tour_finish(TourThen::Settings(SettingsSection::Import), window, cx)
                            }),
                        ),
                    )
                    .child(div().flex_1().min_w_0().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(
                        "You pick what comes over and review it before anything is saved. Later: Settings → Import.",
                    )),
            )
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
        let placement_hint = match placement {
            MinimapPlacement::Beside => "A column of its own, always shown, as in VS Code. Output never runs underneath it.",
            MinimapPlacement::Over => "The terminal keeps its full width. Rest the pointer on the thin handle at its right edge to open the minimap.",
        };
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
                    .child(bullet(p, "Each line of output is a thin stripe in its own colors, highlights included, so errors and long blocks stand out."))
                    .child(bullet(p, "The lighter box is what's on screen: drag it to scroll, or click anywhere on the minimap to jump there."))
                    .child(bullet(p, "Search results show on it too, so you can see at a glance where every match is.")),
            )
            .child(group(
                p,
                vec![
                    tour_row(
                        p,
                        "map",
                        "Show the minimap",
                        "Beside every terminal.",
                        Self::setting_switch("tour-minimap", "Show the minimap", on, p, cx, |s, on| s.minimap = on, Self::apply_terminal_settings),
                    ),
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .when(!on, |el| el.opacity(0.5))
                        .child(tour_text(p, "Where it goes", placement_hint))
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
                    step(1, "Choose a remote desktop", "Click + beside the host's tabs at the top, or right-click the host, and choose Set up RDP… or Set up VNC… to enter its settings. Edit host… → Sessions has them too."),
                    step(
                        2,
                        "Set its port and password",
                        "RDP for Windows and xrdp, VNC for Linux desktops and macOS screen sharing. Connect straight to the address, or through the host's SSH session so nothing travels unencrypted. A password typed there is saved in your vault.",
                    ),
                    step(
                        3,
                        "Open it beside the terminal",
                        "The desktop is a tab of the host's, next to its terminal and files: click it to open it, or to switch between them. Drag the tab out of the window to give the desktop a window of its own, or choose what a click on the host opens in Edit host… → Sessions.",
                    ),
                ],
            ))
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(
                "Scaling, picture quality, full screen and keys such as Ctrl+Alt+Del are in the toolbar above the desktop. Defaults for every host: Settings → Remote desktop.",
            ))
            .into_any_element()
    }

    fn tour_more(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let tip = |icon: &str, title: &str, keys: Option<&str>, about: &str| {
            div()
                .w(px(284.))
                .flex()
                .items_start()
                .gap(px(10.))
                .p(px(12.))
                .rounded(p.corner(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.surface)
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
                                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(title.to_string()))
                                .children(keys.map(|keys| kbd(keys, p))),
                        )
                        .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(about.to_string())),
                )
        };
        let tips = div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .child(tip("search", "Quick connect", Some("Ctrl+Shift+K"), "Find any host or local shell by name, address, user or project. Ctrl+Enter opens another session."))
            .child(tip("plus", "Several sessions", Some("Ctrl+Shift+T"), "Ctrl+click a host, or click + beside its tabs, for another terminal on it. Each gets a tab at the top; right-click one to rename it."))
            .child(tip("list-tree", "Sidebar by keyboard", Some("Ctrl+Shift+H"), "Arrows move and fold, Enter connects, Ctrl+Enter opens another session, F2 renames, Shift+F10 opens the menu, Escape goes back."))
            .child(tip("folder-tree", "Files", Some("Ctrl+Shift+E"), "Browse, upload and download over SFTP in the host's Files tab. Ctrl+Shift+E switches between its terminal and its files."))
            .child(tip("columns-2", "Split view", None, "Drag a host or a tab onto the terminal to open it beside the session you're in."))
            .child(tip("highlighter", "Highlights", None, "Errors, warnings, addresses and more are colored in the output. Edit the rules in Settings → Highlight rules."))
            .child(tip("waypoints", "Jump hosts", None, "Reach hosts behind a bastion: add jump hosts in a host's or a project's form."))
            .child(tip("terminal", "Startup commands", None, "Lines Komando types once the shell is ready, such as sudo -i, set per project or host."))
            .child(tip("share-2", "Share a project", None, "Right-click a project and choose Share project… to hand its hosts to a colleague, without passwords."))
            .child(tip("keyboard", "Settings", Some("Ctrl+,"), "Everything in this tour, and more. Replay the tour from Settings → About."));
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(tips)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        icon_text_button("tour-add-host", "plus", "Add your first host", ButtonKind::Secondary, p).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::AddConnection, window, cx),
                        )),
                    )
                    .child(
                        icon_text_button("tour-import", "import", "Import hosts", ButtonKind::Secondary, p).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.tour_finish(TourThen::Settings(SettingsSection::Import), window, cx),
                        )),
                    ),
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
        .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(label.to_string()))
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
            .font_weight(FontWeight::MEDIUM)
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
            let Some(Overlay::UsageConsent(consent)) = &this.overlay else { panic!("no usage question") };
            assert!(!consent.share, "the switch starts off");
            assert!(this.settings.onboarded && !this.settings.usage_ping);
            assert!(!matches!(this.page, Page::Settings(_)), "what the tour asked for waits for the answer");

            if let Some(Overlay::UsageConsent(consent)) = this.overlay.as_mut() {
                consent.share = true;
            }
            this.finish_usage_consent(window, cx);
            assert!(this.overlay.is_none());
            assert!(this.settings.usage_ping);
            assert!(Settings::load(dir).0.usage_ping, "the choice is saved");
            assert!(matches!(this.page, Page::Settings(SettingsSection::Import)));
        });
    }

    #[test]
    fn closing_the_question_leaves_sharing_off() {
        on_a_fresh_install(|this, dir, window, cx| {
            this.start_tour(window, cx);
            // Skip tour, Escape or ✕.
            this.cancel_overlay(window, cx);
            assert!(matches!(this.overlay, Some(Overlay::UsageConsent(_))));
            if let Some(Overlay::UsageConsent(consent)) = this.overlay.as_mut() {
                consent.share = true;
            }
            // A switch flipped but not confirmed with "Finish setup" counts for nothing.
            this.cancel_overlay(window, cx);
            assert!(this.overlay.is_none());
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
            assert!(this.overlay.is_none());
        });
    }
}
