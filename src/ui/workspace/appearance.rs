//! Themes, fonts and the window's look, applied to every open view.

use super::*;

impl Workspace {
    // ---- appearance -------------------------------------------------------------------

    /// Whether the app is dark in `window`'s appearance.
    pub(super) fn app_dark(&self, window: &Window) -> bool {
        let system_dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        match self.settings.app_theme {
            AppThemeSetting::System => system_dark,
            AppThemeSetting::Light => false,
            AppThemeSetting::Dark => true,
        }
    }

    /// Give a window the app's backdrop (Mica or plain transparency, when picked), light or
    /// dark frame and frame colors. Returns what shows through, if anything.
    pub(super) fn style_window(&self, window: &mut Window, app_dark: bool) -> Option<crate::theme::Backdrop> {
        use crate::theme::Backdrop;
        use gpui::WindowBackgroundAppearance as Look;
        // Our surfaces become partly transparent so what is behind shows through; the
        // slider sets how much. Mica: Windows blurs and tints the desktop behind the window.
        // Transparent: the desktop as it is, through the window's alpha.
        let wanted = match self.settings.window_background {
            _ if !crate::platform::SUPPORTS_BACKDROP => None,
            crate::model::WindowBackground::Opaque => None,
            crate::model::WindowBackground::Mica => Some(Backdrop::Mica),
            crate::model::WindowBackground::Transparent => Some(Backdrop::Desktop),
        };
        // Back to opaque first: gpui leaves the transparent look's composition attribute in
        // place when Mica is picked after it.
        window.set_background_appearance(Look::Opaque);
        crate::platform::set_window_dark_mode(window, app_dark);
        let mica = crate::platform::set_backdrop(window, wanted == Some(Backdrop::Mica));
        let backdrop = match wanted {
            Some(Backdrop::Mica) if mica => Some(Backdrop::Mica),
            Some(Backdrop::Desktop) => Some(Backdrop::Desktop),
            _ => None,
        };
        match backdrop {
            Some(Backdrop::Mica) => window.set_background_appearance(Look::MicaBackdrop),
            Some(Backdrop::Desktop) => window.set_background_appearance(Look::Transparent),
            None => {}
        }
        let opaque = AppPalette::from_theme(self.theme_for(app_dark));
        // With Mica, the caption strip only gets a color when Windows would paint the accent
        // there (see `platform::set_native_caption_color`). A solid canvas would stand out
        // against the see-through title bar, so take what it looks like over Mica instead:
        // the translucent canvas over Mica's base tone.
        let caption = if mica {
            let t = self.settings.background_blur_intensity as f32 / 100.;
            let canvas = opaque.translucent(t, Backdrop::Mica).canvas;
            crate::theme::packed(crate::theme::mica_base(app_dark).blend(canvas))
        } else {
            crate::theme::packed(opaque.canvas)
        };
        crate::platform::set_native_caption_color(window, caption, mica);
        backdrop
    }

    pub(super) fn apply_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_appearance_inner(window, true, cx);
    }

    pub(super) fn apply_initial_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_appearance_inner(window, false, cx);
    }

    fn apply_appearance_inner(&mut self, window: &mut Window, refresh: bool, cx: &mut Context<Self>) {
        crate::ensure_bundled_font(&self.settings.font_family, cx);
        let app_dark = self.app_dark(window);
        let term_dark = self.terminal_dark(app_dark);
        let backdrop = self.style_window(window, app_dark);
        // Every other window too: it is drawn in the same theme.
        let here = window.window_handle().window_id();
        let others: Vec<gpui::AnyWindowHandle> = self.states().filter(|s| s.id != here).map(|s| s.handle).collect();
        for handle in others {
            let _ = handle.update(cx, |_, window, _| {
                let dark = self.app_dark(window);
                self.style_window(window, dark)
            });
        }
        let t = if backdrop.is_some() { self.settings.background_blur_intensity as f32 / 100. } else { 0. };
        let backdrop = backdrop.unwrap_or(crate::theme::Backdrop::Mica);
        cx.set_global(Appearance {
            app: AppPalette::from_theme(self.theme_for(app_dark)).translucent(t, backdrop),
            term: TerminalPalette::for_mode(term_dark, self.terminal_colors_for(term_dark), self.theme_for(term_dark))
                .translucent(t, app_dark, backdrop),
            font_family: if self.settings.font_family.trim().is_empty() { crate::theme::TERMINAL_FONT.into() } else { self.settings.font_family.clone().into() },
            font_size: self.terminal_font_size(),
            font_weight: font_weight(self.settings.font_weight),
            bold_font_weight: font_weight(self.settings.bold_font_weight),
        });
        gpui_component::Theme::change(
            if app_dark { gpui_component::ThemeMode::Dark } else { gpui_component::ThemeMode::Light },
            Some(window),
            cx,
        );
        let app = cx.global::<Appearance>().app;
        gpui_component::Theme::update(cx, |theme| app.apply_components(theme));
        if refresh {
            cx.refresh_windows();
        }
    }

    /// Whether the terminal is dark while the app is dark (`app_dark`) or light.
    pub(super) fn terminal_dark(&self, app_dark: bool) -> bool {
        match self.settings.terminal_theme {
            TerminalThemeSetting::Follow => app_dark,
            TerminalThemeSetting::Light => false,
            TerminalThemeSetting::Dark => true,
        }
    }

    /// The Theme picked for dark or light mode.
    pub(super) fn theme_for(&self, dark: bool) -> &'static crate::theme::ThemeSpec {
        crate::theme::theme(dark, if dark { &self.settings.dark_theme } else { &self.settings.light_theme })
    }

    /// The Terminal Colors id picked for a dark or light terminal.
    pub(super) fn terminal_colors_for(&self, dark: bool) -> &str {
        if dark { &self.settings.dark_terminal_colors } else { &self.settings.light_terminal_colors }
    }

    pub(super) fn set_terminal_colors(&mut self, dark: bool, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let s = &mut self.settings;
        *if dark { &mut s.dark_terminal_colors } else { &mut s.light_terminal_colors } = id.into();
        self.save_appearance(window, cx);
    }

    pub(super) fn set_theme(&mut self, dark: bool, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let s = &mut self.settings;
        *if dark { &mut s.dark_theme } else { &mut s.light_theme } = id.into();
        self.save_appearance(window, cx);
    }

    pub(super) fn set_app_theme(&mut self, theme: AppThemeSetting, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.app_theme = theme;
        self.appearance_other_mode = false;
        self.save_appearance(window, cx);
    }

    pub(super) fn set_terminal_theme(&mut self, theme: TerminalThemeSetting, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.terminal_theme = theme;
        self.save_appearance(window, cx);
    }

    pub(super) fn set_window_background(&mut self, background: crate::model::WindowBackground, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.window_background = background;
        self.save_appearance(window, cx);
    }

    /// Save a changed look setting and show it in every window.
    pub(super) fn save_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_settings(cx);
        self.apply_appearance(window, cx);
    }
}
