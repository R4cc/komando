//! Settings → Appearance: the app and terminal themes, the window, behaviour and
//! presentation mode.

use super::*;

/// Which theme menu: a mode's Theme, or the Terminal Colors of a dark or light terminal.
#[derive(Clone, Copy)]
enum ThemeChoice {
    Theme { dark: bool },
    TerminalColors { dark: bool },
}

/// The saved theme settings while a theme menu shows its entries one by one.
#[derive(Clone)]
pub(in crate::ui::workspace) struct ThemePreview {
    dark_theme: String,
    light_theme: String,
    dark_terminal_colors: String,
    light_terminal_colors: String,
}

impl ThemePreview {
    fn of(s: &Settings) -> Self {
        Self {
            dark_theme: s.dark_theme.clone(),
            light_theme: s.light_theme.clone(),
            dark_terminal_colors: s.dark_terminal_colors.clone(),
            light_terminal_colors: s.light_terminal_colors.clone(),
        }
    }

    fn restore(self, s: &mut Settings) {
        (s.dark_theme, s.light_theme, s.dark_terminal_colors, s.light_terminal_colors) =
            (self.dark_theme, self.light_theme, self.dark_terminal_colors, self.light_terminal_colors);
    }
}

/// Width and height of the Mode choices' window miniatures.
const MODE_THUMB: (f32, f32) = (112., 70.);

/// A choice drawn as a picture with its name below, one of a radio group. The ring around
/// the picture marks the selected one; it is always there, so selecting doesn't shift anything.
fn choice_tile(kind: &'static str, index: usize, label: &'static str, selected: bool, thumb: AnyElement, p: AppPalette) -> gpui::Stateful<gpui::Div> {
    // Unique per tile, so hovering one tile rings only its own picture.
    let group = SharedString::from(format!("{kind}-{index}"));
    div()
        .id((kind, index))
        .role(gpui::Role::RadioButton)
        .aria_label(label)
        .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
        .tab_index(0)
        .group(group.clone())
        .cursor_pointer()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .p(px(3.))
                // The miniatures' 6px corners plus the 3px gap and 2px ring.
                .rounded(px(11.))
                .border_2()
                .border_color(if selected { p.brand } else { gpui::transparent_black() })
                .when(!selected, |el| el.group_hover(group, |s| s.border_color(p.border)))
                .child(thumb),
        )
        .child(
            div()
                .h(px(18.))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(12.5))
                .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if selected { p.text } else { p.text_muted })
                .when(selected, |el| el.child(icon_el("check", 12., p.brand)))
                .child(label),
        )
        .focus_visible(move |s| s.rounded(px(11.)).bg(p.hover))
}

/// A miniature window without text: the sidebar in the Theme's colors beside terminal
/// lines in the Terminal Colors' text and ANSI colors.
fn window_thumb(app: AppPalette, term: &crate::theme::TerminalPalette, (w, h): (f32, f32)) -> AnyElement {
    let nav = app.navigation();
    let c = crate::theme::rgb_to_hsla;
    let fg = c(term.foreground);
    let bar = |w: f32, color: Hsla| div().h(px(3.)).w(px(w)).flex_shrink_0().rounded(px(1.5)).bg(color);
    let row = |bars: Vec<gpui::Div>| div().flex().gap(px(3.)).children(bars);
    let side = (w * 0.26).round();
    div()
        .w(px(w))
        .h(px(h))
        .flex_shrink_0()
        .p(px(4.))
        .flex()
        .gap(px(3.))
        .rounded(px(6.))
        .bg(app.canvas)
        .border_1()
        .border_color(app.border)
        .child(
            div()
                .w(px(side))
                .flex_shrink_0()
                .rounded(px(3.))
                .bg(nav.background)
                .p(px(3.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(div().h(px(6.)).rounded(px(1.5)).bg(nav.active))
                .child(bar(side - 10., nav.text_muted.opacity(0.55)))
                .child(bar(side - 14., nav.text_muted.opacity(0.55)))
                .child(div().flex_1())
                .child(div().size(px(5.)).rounded_full().bg(nav.brand)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .rounded(px(3.))
                .bg(c(term.background))
                .p(px(5.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(row(vec![bar(12., c(term.ansi[2])), bar(22., fg)]))
                .child(row(vec![bar(30., fg.opacity(0.7))]))
                .child(row(vec![bar(10., c(term.ansi[3])), bar(16., fg.opacity(0.7))]))
                .child(row(vec![bar(10., c(term.ansi[1])), bar(20., fg.opacity(0.7))]))
                .child(row(vec![bar(12., c(term.ansi[2])), div().w(px(4.)).h(px(6.)).bg(c(term.cursor))]).items_center()),
        )
        .into_any_element()
}

/// The System choice: the dark window's left half beside the light window's right half.
fn system_thumb(
    (dark_app, dark_term): &(AppPalette, crate::theme::TerminalPalette),
    (light_app, light_term): &(AppPalette, crate::theme::TerminalPalette),
) -> AnyElement {
    let (w, h) = MODE_THUMB;
    let half = w / 2.;
    div()
        .w(px(w))
        .h(px(h))
        .flex_shrink_0()
        .flex()
        .child(div().w(px(half)).h_full().overflow_hidden().child(window_thumb(*dark_app, dark_term, MODE_THUMB)))
        .child(
            div()
                .relative()
                .w(px(half))
                .h_full()
                .overflow_hidden()
                .child(div().absolute().top_0().left(px(-half)).child(window_thumb(*light_app, light_term, MODE_THUMB))),
        )
        .into_any_element()
}

/// A small picture of a window in one mode: the sidebar in the Theme's colors beside a
/// terminal in its Terminal Colors, showing the ANSI colors programs use most.
fn mode_preview(app: AppPalette, term: crate::theme::TerminalPalette, font: SharedString) -> AnyElement {
    use alacritty_terminal::vte::ansi::Rgb;
    let nav = app.navigation();
    let c = |rgb: Rgb| crate::theme::rgb_to_hsla(rgb);
    let (fg, red, green, yellow, blue) = (c(term.foreground), c(term.ansi[1]), c(term.ansi[2]), c(term.ansi[3]), c(term.ansi[4]));
    let run = |text: &'static str, color: Hsla| div().flex_shrink_0().text_color(color).child(text);
    let line = |runs: Vec<gpui::Div>| div().flex().whitespace_nowrap().children(runs);
    let prompt = |command: &'static str| vec![run("ops@web", green), run(":", fg), run("~", blue), run(command, fg)];
    let bar = |w: f32, color: Hsla| div().h(px(4.)).w(px(w)).rounded(px(2.)).bg(color);
    let sidebar = div()
        .w(px(64.))
        .flex_shrink_0()
        .rounded(px(3.))
        .bg(nav.background)
        .border_1()
        .border_color(nav.border)
        .p(px(5.))
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().h(px(10.)).px(px(3.)).flex().items_center().child(bar(26., nav.text.opacity(0.75))))
        .child(div().h(px(12.)).px(px(3.)).flex().items_center().rounded(px(2.)).bg(nav.active).child(bar(32., nav.active_text)))
        .child(div().h(px(10.)).px(px(3.)).flex().items_center().child(bar(36., nav.text_muted.opacity(0.6))))
        .child(div().h(px(10.)).px(px(3.)).flex().items_center().child(bar(22., nav.text_muted.opacity(0.6))))
        .child(div().flex_1())
        .child(div().px(px(3.)).child(div().size(px(8.)).rounded_full().bg(nav.brand)));
    let mut last = prompt("$ ");
    last.push(div().flex_shrink_0().w(px(6.)).h(px(12.)).bg(c(term.cursor)));
    let terminal = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(3.))
        .bg(c(term.background))
        .border_1()
        .border_color(app.border)
        .px(px(8.))
        .py(px(6.))
        .flex()
        .flex_col()
        .font_family(font)
        .text_size(px(10.))
        .line_height(px(15.))
        .child(line(prompt("$ systemctl status")))
        .child(line(vec![run("● ", green), run("Active: ", fg), run("running", green)]))
        .child(line(vec![run("warning", yellow), run(": disk 91% full", fg)]))
        .child(line(vec![run("error", red), run(": backup failed", fg)]))
        .child(line(last).items_center());
    div()
        .h(px(108.))
        .p(px(5.))
        .flex()
        .gap(px(5.))
        .rounded(app.corner(4.))
        .bg(app.canvas)
        .border_1()
        .border_color(app.border)
        .child(sidebar)
        .child(terminal)
        .into_any_element()
}

impl Workspace {
    /// Settings → Close from the sidebar: how a sidebar row closes its Session.
    fn quick_close_dropdown(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use gpui_component::button::Button;
        use gpui_component::menu::DropdownMenu as _;
        let current = self.settings.quick_close;
        let ws = cx.entity().downgrade();
        Button::new("quick-close")
            .accessibility_label(format!("Close from the sidebar: {}", current.label()))
            .bg(p.popover)
            .text_color(p.popover_text)
            .border_color(p.input)
            .label(current.label())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for choice in crate::model::QuickClose::ALL {
                    let ws = ws.clone();
                    menu = menu.item(PopupMenuItem::new(choice.label()).checked(choice == current).on_click(move |_, _, cx| {
                        let _ = ws.update(cx, |this, cx| {
                            this.settings.quick_close = choice;
                            this.save_settings_and_notify(cx);
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// Settings → Background: what shows through the window.
    fn window_background_dropdown(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use gpui_component::button::Button;
        use gpui_component::menu::DropdownMenu as _;
        let current = self.settings.window_background;
        let ws = cx.entity().downgrade();
        Button::new("window-background")
            .accessibility_label(format!("Background: {}", current.label()))
            .bg(p.popover)
            .text_color(p.popover_text)
            .border_color(p.input)
            .label(current.label())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for choice in crate::model::WindowBackground::ALL {
                    let ws = ws.clone();
                    menu = menu.item(PopupMenuItem::new(choice.label()).checked(choice == current).on_click(move |_, window, cx| {
                        let _ = ws.update(cx, |this, cx| this.set_window_background(choice, window, cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// Hand a changed Minimize to tray to the tray icon (Windows only), and save it.
    pub(in crate::ui::workspace) fn apply_minimize_to_tray(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if let Some(tray) = &self.tray {
            tray.set_enabled(self.settings.minimize_to_tray);
        }
        self.save_settings_and_notify(cx);
    }

    pub(super) fn settings_appearance(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let app = self.settings.app_theme;
        let term = self.settings.terminal_theme;
        let background = self.settings.window_background;
        // The mode the windows show right now, which System resolves from Windows.
        let showing_dark = cx.global::<Appearance>().app.dark;
        let mode_choice = {
            let (dark, light) = (self.mode_look(true), self.mode_look(false));
            let tile = |i: usize, label: &'static str, thumb: AnyElement| {
                let theme = [AppThemeSetting::Dark, AppThemeSetting::Light, AppThemeSetting::System][i];
                choice_tile("app-theme", i, label, app == theme, thumb, p)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.set_app_theme(theme, window, cx)))
            };
            div()
                .id("app-theme")
                .role(gpui::Role::RadioGroup)
                .aria_label("Mode")
                .flex()
                .gap(px(12.))
                .child(tile(0, "Dark", window_thumb(dark.0, &dark.1, MODE_THUMB)))
                .child(tile(1, "Light", window_thumb(light.0, &light.1, MODE_THUMB)))
                .child(tile(2, "System", system_thumb(&dark, &light)))
                .into_any_element()
        };
        let term_choice = segmented(
            "term-theme",
            &[
                ("Match app", term == TerminalThemeSetting::Follow),
                ("Always dark", term == TerminalThemeSetting::Dark),
                ("Always light", term == TerminalThemeSetting::Light),
            ],
            p,
            cx,
            |this, i, window, cx| {
                let theme = [TerminalThemeSetting::Follow, TerminalThemeSetting::Dark, TerminalThemeSetting::Light][i];
                this.set_terminal_theme(theme, window, cx);
            },
        );
        // The theme of the mode in use. Following Windows, the other mode can be shown to
        // change it before Windows switches; otherwise picking that Mode shows it.
        let other = app == AppThemeSetting::System && self.appearance_other_mode;
        let modes = self.mode_theme(showing_dark != other, other, app == AppThemeSetting::System, p, cx);

        let icon_choice = {
            let tile = |i: usize, icon: AppIcon, label: &'static str| {
                let thumb = div()
                    .size(px(56.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(p.corner(6.))
                    .bg(p.muted)
                    .child(logo(icon).element(36.))
                    .into_any_element();
                choice_tile("app-icon", i, label, self.settings.app_icon == icon, thumb, p)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.settings.app_icon = icon;
                        this.save_appearance(window, cx);
                    }))
            };
            div()
                .id("app-icon")
                .role(gpui::Role::RadioGroup)
                .aria_label("App icon")
                .flex()
                .gap(px(10.))
                .child(tile(0, AppIcon::Dark, "Dark"))
                .child(tile(1, AppIcon::Light, "Light"))
                .into_any_element()
        };
        let slider = self.blur_slider.clone().map(|s| Slider::new(&s).into_any_element());
        let mut window_rows = vec![setting_row(
            p,
            "App icon",
            "",
            icon_choice,
        )];
        // Windows only (`platform::SUPPORTS_BACKDROP`): elsewhere the window stays opaque.
        if crate::platform::SUPPORTS_BACKDROP {
            window_rows.push(setting_row(
                p,
                "Background",
                match background {
                    crate::model::WindowBackground::Opaque => "",
                    crate::model::WindowBackground::Mica => "The desktop shows through, blurred. Needs Windows 11.",
                    crate::model::WindowBackground::Transparent => "The desktop and the windows behind show through.",
                },
                self.window_background_dropdown(p, cx),
            ));
        }
        if background != crate::model::WindowBackground::Opaque && crate::platform::SUPPORTS_BACKDROP {
            window_rows.push(setting_row(
                p,
                "Transparency",
                "",
                div()
                    .w(px(260.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().children(slider))
                    .child(value_label(format!("{}%", self.settings.background_blur_intensity), p))
                    .into_any_element(),
            ));
        }

        let mut behaviour_rows = vec![setting_row(
            p,
            "Expand sidebar on hover",
            "Slides out at the window's left edge. Ctrl+Shift+B pins it open.",
            switch("sidebar-auto-hide".into(), "Expand sidebar on hover", self.settings.sidebar_auto_hide, p)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_sidebar_auto_hide(!this.settings.sidebar_auto_hide, cx)))
                .into_any_element(),
        )];
        behaviour_rows.push(setting_row(
            p,
            "Restore tabs on start",
            "",
            switch("restore-tabs".into(), "Restore tabs on start", self.settings.restore_tabs, p)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_restore_tabs(!this.settings.restore_tabs, cx)))
                .into_any_element(),
        ));
        behaviour_rows.push(setting_row(
            p,
            "Close from the sidebar",
            "On hover, the status dot of a row with one session turns into ×. A middle-click on a row closes its session.",
            self.quick_close_dropdown(p, cx),
        ));
        if cfg!(windows) {
            behaviour_rows.push(setting_row(
                p,
                "Minimize to tray",
                "Komando stays in the notification area when you minimize or close it.",
                Self::setting_switch(
                    "minimize-to-tray",
                    "Minimize to tray",
                    self.settings.minimize_to_tray,
                    p,
                    cx,
                    |s, on| s.minimize_to_tray = on,
                    Self::apply_minimize_to_tray,
                ),
            ));
            if self.settings.minimize_to_tray {
                behaviour_rows.push(setting_row(
                    p,
                    "Disconnect when closed to tray",
                    "Closing Komando's window disconnects all sessions; their output stays, to reconnect when you're back. Minimizing keeps them running.",
                    Self::setting_switch(
                        "disconnect-on-close-to-tray",
                        "Disconnect when closed to tray",
                        self.settings.disconnect_on_close_to_tray,
                        p,
                        cx,
                        |s, on| s.disconnect_on_close_to_tray = on,
                        Self::save_settings_and_notify,
                    ),
                ));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block(
                "Theme",
                p,
                group(p, std::iter::once(setting_row(p, "Mode", "", mode_choice))
                    .chain(modes)
                    .chain([setting_row(p, "Terminal", "", term_choice)])
                    .collect()),
            ))
            .child(settings_block("Window", p, group(p, window_rows)))
            .child(settings_block("Behaviour", p, group(p, behaviour_rows)))
            .child(settings_block("Presentation mode", p, self.presentation_settings(p, cx)))
            .into_any_element()
    }

    /// What a theme menu shows and keeps for `choice`: moving through it applies each entry
    /// without saving, picking one saves it, and closing it otherwise puts the saved one back.
    fn theme_menu_handlers(&self, choice: ThemeChoice, cx: &mut Context<Self>) -> crate::ui::theme_picker::Handlers {
        let ws = cx.entity().downgrade();
        let (preview, select, closed) = (ws.clone(), ws.clone(), ws);
        crate::ui::theme_picker::Handlers {
            preview: Box::new(move |id, window, cx| {
                let _ = preview.update(cx, |this, cx| this.preview_theme(choice, id, window, cx));
            }),
            select: Box::new(move |id, window, cx| {
                let _ = select.update(cx, |this, cx| {
                    // Kept: closing the menu now has nothing to put back.
                    this.theme_preview = None;
                    match choice {
                        ThemeChoice::Theme { dark } => this.set_theme(dark, id, window, cx),
                        ThemeChoice::TerminalColors { dark } => this.set_terminal_colors(dark, id, window, cx),
                    }
                });
            }),
            closed: Box::new(move |window, cx| {
                let _ = closed.update(cx, |this, cx| this.end_theme_preview(window, cx));
            }),
        }
    }

    /// Show `id` (or, with `None`, the saved choice) for `choice` without saving it.
    fn preview_theme(&mut self, choice: ThemeChoice, id: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.theme_preview.get_or_insert_with(|| ThemePreview::of(&self.settings)).clone();
        let field = match choice {
            ThemeChoice::Theme { dark: true } => (&mut self.settings.dark_theme, saved.dark_theme),
            ThemeChoice::Theme { dark: false } => (&mut self.settings.light_theme, saved.light_theme),
            ThemeChoice::TerminalColors { dark: true } => (&mut self.settings.dark_terminal_colors, saved.dark_terminal_colors),
            ThemeChoice::TerminalColors { dark: false } => (&mut self.settings.light_terminal_colors, saved.light_terminal_colors),
        };
        let value = id.map_or(field.1, str::to_string);
        if *field.0 != value {
            *field.0 = value;
            self.apply_appearance(window, cx);
        }
    }

    /// A theme menu closed: put back what was saved, unless an entry was picked.
    fn end_theme_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(saved) = self.theme_preview.take() {
            saved.restore(&mut self.settings);
            self.apply_appearance(window, cx);
        }
    }

    /// Settings → Appearance → Presentation mode: what presenting changes, and a way to start it.
    fn presentation_settings(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let presenting = self.presenting();
        let (full_screen, hide_sidebar) = (self.settings.presentation_full_screen, self.settings.presentation_hide_sidebar);
        group(
            p,
            vec![
                setting_row(
                    p,
                    if presenting { "Presenting" } else { "Presentation mode" },
                    "Larger terminal text for people watching your screen, in a meeting or a screen share. \
                     Ctrl+Shift+P or the ☰ menu starts and ends it.",
                    button("presentation-toggle", if presenting { "Stop presenting" } else { "Start presenting" }, ButtonKind::Secondary, p)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_presentation(window, cx)))
                        .into_any_element(),
                ),
                setting_row(
                    p,
                    "Terminal font size",
                    &format!("Instead of {} px while presenting.", self.settings.font_size),
                    div()
                        .w(px(260.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(div().flex_1().children(self.presentation_slider.clone().map(|s| Slider::new(&s).into_any_element())))
                        .child(value_label(format!("{} px", self.settings.presentation_font_size), p))
                        .into_any_element(),
                ),
                setting_row(
                    p,
                    "Full screen",
                    "",
                    Self::setting_switch(
                        "presentation-full-screen",
                        "Full screen while presenting",
                        full_screen,
                        p,
                        cx,
                        |s, on| s.presentation_full_screen = on,
                        Self::save_settings_and_notify,
                    ),
                ),
                setting_row(
                    p,
                    "Hide the sidebar",
                    "Keeps your hosts and projects off the shared screen. Ctrl+Shift+B still shows it.",
                    Self::setting_switch(
                        "presentation-hide-sidebar",
                        "Hide the sidebar while presenting",
                        hide_sidebar,
                        p,
                        cx,
                        |s, on| s.presentation_hide_sidebar = on,
                        Self::save_settings_and_notify,
                    ),
                ),
            ],
        )
    }

    /// The app and terminal colors one mode shows, opaque, as the previews draw them.
    fn mode_look(&self, dark: bool) -> (AppPalette, crate::theme::TerminalPalette) {
        let term_dark = self.terminal_dark(dark);
        (
            AppPalette::from_theme(self.theme_for(dark)),
            crate::theme::TerminalPalette::for_mode(term_dark, self.terminal_colors_for(term_dark), self.theme_for(term_dark)),
        )
    }

    /// The theme of one mode: a preview of the app and its terminal beside the Theme and
    /// Terminal Colors that make it. `other`: the mode Windows is not in right now, shown
    /// while following Windows (`system`), which offers to switch between the two.
    fn mode_theme(&self, dark: bool, other: bool, system: bool, p: AppPalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme_for(dark);
        // With the terminal kept dark or light, this mode's terminal has the other mode's
        // Terminal Colors, and they are picked here.
        let term_dark = self.terminal_dark(dark);
        let (app, term) = self.mode_look(dark);
        let font: SharedString = if self.settings.font_family.trim().is_empty() {
            crate::theme::TERMINAL_FONT.into()
        } else {
            self.settings.font_family.clone().into()
        };
        let theme_dropdown =
            crate::ui::theme_picker::dropdown(dark, theme, p, self.theme_menu_handlers(ThemeChoice::Theme { dark }, cx));
        let colors_dropdown = crate::ui::theme_picker::terminal_dropdown(
            term_dark,
            self.terminal_colors_for(term_dark),
            self.theme_for(term_dark),
            p,
            self.theme_menu_handlers(ThemeChoice::TerminalColors { dark: term_dark }, cx),
        );
        let colors_label = match (term_dark == dark, term_dark) {
            (true, _) => "Terminal colors",
            (false, true) => "Terminal colors (always dark)",
            (false, false) => "Terminal colors (always light)",
        };
        let mode_name = if dark { "Dark mode" } else { "Light mode" };
        let header = div()
            .min_h(px(22.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon_el(if dark { "moon" } else { "sun" }, 15., p.text_muted))
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .child(if other {
                        format!("{mode_name}, used when {} switches", if cfg!(windows) { "Windows" } else { "the system" })
                    } else {
                        mode_name.to_string()
                    }),
            )
            .when(system, |el| {
                let label = if dark { "Edit light mode" } else { "Edit dark mode" };
                el.child(
                    button("appearance-other-mode", label, ButtonKind::Ghost, p).flex_shrink_0().on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.appearance_other_mode = !this.appearance_other_mode;
                            cx.notify();
                        },
                    )),
                )
            });
        // Controls sit at the right edge like every other row's, at one width.
        let control = |el: AnyElement| div().w(px(320.)).child(el).into_any_element();
        vec![
            div().flex().flex_col().gap(px(12.)).child(header).child(mode_preview(app, term, font)).into_any_element(),
            setting_row(p, "Theme", "", control(theme_dropdown.into_any_element())),
            setting_row(p, colors_label, "", control(colors_dropdown.into_any_element())),
        ]
    }
}
