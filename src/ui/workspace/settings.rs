//! The Settings page: a full-window page with category navigation on the left.
//! Sessions keep running behind it; Esc or "Back to sessions" returns to them.

use std::sync::OnceLock;

use super::*;
use crate::model::MinimapPlacement;
use crate::ui::rows_in_view::{RowsInView, rows_in_view};

mod about;
mod appearance;
mod file_browser;
mod general;
mod highlight_sets;
mod remote_desktop;
mod search;
mod security;
mod shells;
mod terminal;
mod terminal_input;

use terminal::FontWeightKind;

// The rest of the workspace reaches these through `settings::`.
pub(super) use about::VERSION;
pub(super) use appearance::ThemePreview;
pub(super) use search::SettingsSearch;
pub(super) use shells::ShellEditor;
pub(super) use terminal::{FontNames, MINIMAP_PLACEMENTS};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsSection {
    General,
    Appearance,
    Terminal,
    TerminalInput,
    Highlights,
    Shells,
    FileBrowser,
    RemoteDesktop,
    Vault,
    Security,
    Import,
    About,
}

impl SettingsSection {
    /// In the order the Settings page lists them.
    pub const ALL: [SettingsSection; 12] = [
        Self::General,
        Self::Appearance,
        Self::Terminal,
        Self::TerminalInput,
        Self::Highlights,
        Self::Shells,
        Self::FileBrowser,
        Self::RemoteDesktop,
        Self::Vault,
        Self::Security,
        Self::Import,
        Self::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::TerminalInput => "Terminal input",
            Self::Highlights => "Highlight rules",
            Self::Shells => "Local shells",
            Self::FileBrowser => "File browser",
            Self::RemoteDesktop => "Remote desktop",
            Self::Vault => "Vault",
            Self::Security => "Security & privacy",
            Self::Import => "Import",
            Self::About => "About",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "sliders-horizontal",
            Self::Appearance => "palette",
            Self::Terminal => "square-terminal",
            Self::TerminalInput => "keyboard",
            Self::Highlights => "highlighter",
            Self::Shells => "terminal",
            Self::FileBrowser => "folder-open",
            Self::RemoteDesktop => "monitor",
            Self::Vault => "key-round",
            Self::Security => "shield",
            Self::Import => "import",
            Self::About => "info",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::General => "",
            Self::Appearance => "",
            Self::Terminal => "",
            Self::TerminalInput => "The keyboard, the mouse, and copy and paste in terminals.",
            Self::Highlights => "Colors what the rules match in terminal output, such as errors, warnings and addresses.",
            Self::Shells => "The shells listed at the top of the sidebar.",
            Self::FileBrowser => "For SFTP and FTP sessions.",
            Self::RemoteDesktop => "Defaults for RDP and VNC connections. Choices made in a desktop's toolbar are kept for its host.",
            Self::Vault => "Your saved passwords and keys, encrypted with your master password.",
            Self::Security => "",
            Self::Import => "Passwords and keys stay behind. Nothing is saved until you confirm the review.",
            Self::About => "",
        }
    }
}

fn logo() -> &'static crate::ui::artwork::Artwork {
    static LOGO: OnceLock<crate::ui::artwork::Artwork> = OnceLock::new();
    // 512 px copy of assets/icon.png: plenty sharp at 72 px even at 4x scale, half the bytes.
    LOGO.get_or_init(|| crate::ui::artwork::Artwork::png(include_bytes!("../../../packaging/linux/komando.png"), 0., 0.))
}

impl Workspace {
    pub(super) fn open_settings(&mut self, section: SettingsSection, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_settings_controls(window, cx);
        // Shown secrets don't stay on screen behind another page.
        self.vault_revealed.clear();
        self.w.overlay = None;
        self.confirm_delete_set.clear();
        self.confirm_remove_shell.clear();
        // The pages share one scroll position: another page starts at its top.
        if self.w.page != Page::Settings(section) {
            self.settings_search.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
        // Picking a page, or a result, leaves the search.
        self.clear_settings_search(window, cx);
        self.w.page = Page::Settings(section);
        window.focus(&self.w.focus, cx);
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.w.page = Page::Sessions;
        self.vault_revealed.clear();
        self.forget_import_result();
        self.clear_settings_search(window, cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// The Settings fields are one set for every window, but what is typed in one, and leaving it,
    /// reach the Workspace through the window it was made in: with that one closed, a font typed
    /// in another was never saved. Used in another window, they are made again there.
    fn claim_settings_controls(&mut self, window: &Window) {
        let here = window.window_handle().window_id();
        // A shell being added or edited in another window keeps what was typed.
        let shell_form = self.states().any(|state| matches!(state.overlay, Some(Overlay::ShellForm)));
        if self.settings_controls_in == Some(here) || shell_form {
            return;
        }
        self.settings_controls_in = Some(here);
        self.blur_slider = None;
        self.font_slider = None;
        self.presentation_slider = None;
        self.shell_editor = None;
        self.word_separators_input = None;
        self.ssh_agent_input = None;
        self.font_input = None;
        self.font_suggest = None;
        self.weight_inputs = None;
        self.settings_search.forget_input();
    }

    /// Sliders and inputs keep their own state, so they are created once and reused in a window.
    pub(super) fn ensure_settings_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.claim_settings_controls(window);
        self.ensure_settings_search(window, cx);
        if self.blur_slider.is_none() {
            let value = self.settings.background_blur_intensity as f32;
            self.blur_slider = Some(self.settings_slider(0., 100., 5., value, window, cx, |this, value, window, cx| {
                let blur = value as u8;
                if blur != this.settings.background_blur_intensity {
                    this.settings.background_blur_intensity = blur;
                    this.apply_appearance(window, cx);
                }
            }));
        }
        if self.font_slider.is_none() {
            let value = self.settings.font_size;
            self.font_slider = Some(self.settings_slider(10., 24., 1., value, window, cx, |this, size, window, cx| {
                if size != this.settings.font_size {
                    this.settings.font_size = size;
                    this.apply_appearance(window, cx);
                }
            }));
        }
        if self.presentation_slider.is_none() {
            let range = main_menu::PRESENTATION_FONT_SIZES;
            let (min, max) = (*range.start(), *range.end());
            let value = self.settings.presentation_font_size.clamp(min, max);
            self.presentation_slider = Some(self.settings_slider(min, max, 1., value, window, cx, |this, size, window, cx| {
                if size != this.settings.presentation_font_size {
                    this.settings.presentation_font_size = size;
                    if this.presenting() {
                        this.apply_appearance(window, cx);
                    }
                    cx.notify();
                }
            }));
        }
        if self.shell_editor.is_none() {
            let (name_hint, program_hint, args_hint) = if cfg!(windows) {
                ("Ubuntu (WSL)", "wsl.exe", "-d Ubuntu")
            } else {
                ("Bash", "/bin/bash", "-l")
            };
            let name = cx.new(|cx| InputState::new(window, cx).placeholder(name_hint));
            let program = cx.new(|cx| InputState::new(window, cx).placeholder(program_hint));
            let args = cx.new(|cx| InputState::new(window, cx).placeholder(args_hint));
            for input in [&name, &program, &args] {
                let sub = cx.subscribe_entered(input, window, |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.save_shell(window, cx),
                    // Typing answers the complaint, as in the host form.
                    InputEvent::Change => {
                        if let Some(editor) = this.shell_editor.as_mut()
                            && editor.error.take().is_some()
                        {
                            cx.notify();
                        }
                    }
                    _ => {}
                });
                self._subscriptions.push(sub);
            }
            let icon_query = self.new_icon_query(window, cx);
            self.shell_editor = Some(ShellEditor { name, program, args, icon: None, icon_query, editing: None, error: None });
        }
        if self.word_separators_input.is_none() {
            let value = self.settings.pointer.word_separators.clone();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
            let sub = cx.subscribe_entered(&input, window, |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let value = input.read(cx).value().to_string();
                    // Empty brings the defaults back, in the field too.
                    let value = if value.is_empty() {
                        let default = crate::model::DEFAULT_WORD_SEPARATORS.to_string();
                        input.update(cx, |input, cx| input.set_value(default.clone(), window, cx));
                        default
                    } else {
                        value
                    };
                    if value != this.settings.pointer.word_separators {
                        this.settings.pointer.word_separators = value;
                        this.apply_terminal_settings(cx);
                    }
                }
            });
            self._subscriptions.push(sub);
            self.word_separators_input = Some(input);
        }
        if self.ssh_agent_input.is_none() {
            let value = self.settings.ssh_agent.clone();
            let placeholder = if cfg!(windows) { crate::session::agent::OPENSSH_PIPE } else { "$SSH_AUTH_SOCK" };
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder));
            let sub = cx.subscribe_entered(&input, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let value = input.read(cx).value().trim().to_string();
                    if value != this.settings.ssh_agent {
                        // Sessions connected from now on use it.
                        this.settings.ssh_agent = value;
                        this.save_settings_and_notify(cx);
                    }
                }
            });
            self._subscriptions.push(sub);
            self.ssh_agent_input = Some(input);
        }
        if self.font_input.is_none() {
            let family = self.settings.font_family.clone();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(family).placeholder(crate::theme::TERMINAL_FONT));
            let sub = cx.subscribe_entered(&input, window, |this, input, event: &InputEvent, window, cx| {
                // Typing opens the installed fonts that match; Enter takes the one picked.
                if matches!(event, InputEvent::Change | InputEvent::Focus) {
                    if this.font_names.is_none() {
                        crate::ensure_all_bundled_fonts(cx);
                        this.font_names = Some(FontNames::new(window.text_system().all_font_names()));
                    }
                    this.font_suggest = Some(0);
                    cx.notify();
                }
                if let (InputEvent::PressEnter { .. }, Some(i)) = (event, this.font_suggest) {
                    let query = input.read(cx).value().to_string();
                    if let Some(name) = this.font_names.as_ref().and_then(|names| names.matches(&query).nth(i)) {
                        input.update(cx, |f, cx| f.set_value(name, window, cx));
                    }
                }
                // Saved once the field is left (or on Enter), if it changed.
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.font_suggest = None;
                    let value = input.read(cx).value().trim().to_string();
                    let family = if value.is_empty() { Settings::default().font_family } else { value };
                    if family != this.settings.font_family {
                        this.settings.font_family = family;
                        this.save_appearance(window, cx);
                        this.show_toast("Saved the terminal font.", cx);
                    }
                }
            });
            self._subscriptions.push(sub);
            self.font_input = Some(input);
        }
        if self.weight_inputs.is_none() {
            let inputs = [FontWeightKind::Regular, FontWeightKind::Bold].map(|kind| {
                let value = self.font_weight_of(kind).to_string();
                let input = cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(kind.default().to_string()));
                let sub = cx.subscribe_entered(&input, window, move |this, input, event: &InputEvent, window, cx| {
                    // Saved once the field is left (or on Enter), if it changed.
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let text = input.read(cx).value().to_string();
                        match crate::model::parse_font_weight(&text) {
                            Some(weight) => {
                                if this.set_font_weight(kind, weight, window, cx) {
                                    this.show_toast(match kind {
                                        FontWeightKind::Regular => "Saved the font weight.",
                                        FontWeightKind::Bold => "Saved the bold font weight.",
                                    }, cx);
                                }
                            }
                            None => {
                                // Put back the weight in use.
                                let current = this.font_weight_of(kind).to_string();
                                input.update(cx, |i, cx| i.set_value(current, window, cx));
                                if !text.trim().is_empty() {
                                    this.show_toast("A font weight is a whole number from 100 to 900.", cx);
                                }
                            }
                        }
                    }
                });
                self._subscriptions.push(sub);
                input
            });
            self.weight_inputs = Some(inputs);
        }
    }

    /// A settings slider from `min` to `max`. It previews live while dragging, handing
    /// `change` each value rounded and kept in range, and writes the settings to disk on
    /// release. The slider reports every pointer move, so `change` should only restyle
    /// anything when the value is new.
    #[allow(clippy::too_many_arguments)]
    fn settings_slider(
        &mut self,
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: fn(&mut Self, f32, &mut Window, &mut Context<Self>),
    ) -> Entity<SliderState> {
        let slider = cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value));
        let sub = cx.subscribe_entered(&slider, window, move |this, _, event: &SliderEvent, window, cx| match event {
            SliderEvent::Change(value) => change(this, value.end().round().clamp(min, max), window, cx),
            SliderEvent::Release(_) => this.save_settings(cx),
        });
        self._subscriptions.push(sub);
        slider
    }

    /// A switch for one setting: a click sets it to the opposite of `on`, the value shown,
    /// then `then` saves it and applies it wherever it matters.
    pub(super) fn setting_switch(
        id: &'static str,
        label: &'static str,
        on: bool,
        p: AppPalette,
        cx: &mut Context<Self>,
        set: fn(&mut Settings, bool),
        then: fn(&mut Self, &mut Context<Self>),
    ) -> AnyElement {
        switch(id.into(), label, on, p)
            .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                set(&mut this.settings, !on);
                then(this, cx);
            }))
            .into_any_element()
    }

    /// A [`Self::setting_switch`] that a policy can switch off: with `managed` it is shown off
    /// and disabled, and says why.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn managed_switch(
        managed: bool,
        id: &'static str,
        label: &'static str,
        on: bool,
        p: AppPalette,
        cx: &mut Context<Self>,
        set: fn(&mut Settings, bool),
        then: fn(&mut Self, &mut Context<Self>),
    ) -> AnyElement {
        if !managed {
            return Self::setting_switch(id, label, on, p, cx, set, then);
        }
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().text_size(px(12.)).text_color(p.text_muted).child(crate::policy::MANAGED))
            .child(disabled_switch(id.into(), format!("{label}. {}", crate::policy::MANAGED), p))
            .into_any_element()
    }

    /// A row of choices for one setting: picking one sets it with `set`, then runs `then`
    /// (applies or saves it, and whatever follows from it).
    pub(super) fn setting_choice<T: Copy + PartialEq + 'static>(
        id: &'static str,
        choices: &'static [(T, &'static str)],
        current: T,
        p: AppPalette,
        cx: &mut Context<Self>,
        set: fn(&mut Settings, T),
        then: fn(&mut Self, &mut Context<Self>),
    ) -> AnyElement {
        let options: Vec<_> = choices.iter().map(|&(value, label)| (label, value == current)).collect();
        segmented(id, &options, p, cx, move |this, i, _, cx| {
            set(&mut this.settings, choices[i].0);
            then(this, cx);
        })
    }

    /// For settings that only need writing to disk and the page redrawn.
    pub(super) fn save_settings_and_notify(&mut self, cx: &mut Context<Self>) {
        self.save_settings(cx);
        cx.notify();
    }

    /// `section`'s page, below its title.
    fn settings_body(&self, section: SettingsSection, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        match section {
            SettingsSection::General => self.settings_general(p, cx),
            SettingsSection::Appearance => self.settings_appearance(p, cx),
            SettingsSection::Terminal => self.settings_terminal(p, cx),
            SettingsSection::TerminalInput => self.settings_terminal_input(p, cx),
            SettingsSection::Highlights => self.settings_highlights(p, cx),
            SettingsSection::Shells => self.settings_shells(p, cx),
            SettingsSection::FileBrowser => self.settings_file_browser(p, cx),
            SettingsSection::RemoteDesktop => self.settings_remote_desktop(p, cx),
            SettingsSection::Vault => self.settings_vault(p, cx),
            SettingsSection::Security => self.settings_security(p, cx),
            SettingsSection::Import => self.settings_import(p, cx),
            SettingsSection::About => self.settings_about(p, cx),
        }
    }

    pub(super) fn render_settings(&self, section: SettingsSection, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let searching = self.settings_search.searching();
        let nav = {
        let p = p.navigation();
        island(p)
            .id("settings-navigation")
            .role(gpui::Role::TabList)
            .aria_label("Settings")
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(8.))
            .gap(px(2.))
            .child(
                div()
                    .id("settings-back")
                    .role(gpui::Role::Button)
                    .aria_label("Back to sessions")
                    .tab_index(0)
                    .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                    .h(px(36.))
                    .px(px(8.))
                    .mb(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(p.corner(8.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(p.text_muted)
                    .hover(|s| s.bg(p.hover).text_color(p.hover_text))
                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.close_settings(window, cx)))
                    .child(icon_el("arrow-left", 15., p.text_muted))
                    .child(div().flex_1().child("Back to sessions"))
                    .child(kbd("Esc", p)),
            )
            .child(div().px(px(8.)).pt(px(4.)).pb(px(6.)).child(section_label("Settings", p)))
            // The search field spans the rows' width; its focus ring grows into the card's
            // padding, so nothing clips it or moves when it's clicked.
            .children(self.render_settings_search(p, cx).map(|field| div().flex_shrink_0().mb(px(8.)).child(field)))
            // The list scrolls on its own when the window is too short for every section,
            // keeping the Vault row and the version below it in view.
            .child(
                div()
                    .id("settings-sections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(SettingsSection::ALL.into_iter().map(|s| {
                // While searching, no page is open, and pages with nothing found fade.
                let active = s == section && !searching;
                let found = self.settings_search.matches_in(s);
                div()
                    .id(SharedString::from(format!("settings-{}", s.label())))
                    .role(gpui::Role::Tab)
                    .aria_label(s.label())
                    .aria_selected(active)
                    .tab_index(0)
                    .focus_visible(move |st| crate::ui::widgets::focus_outline(st, p.focus))
                    .h(px(36.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(p.corner(8.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(if active { p.text } else { p.text_muted })
                    .when(active, |el| el.bg(p.active).text_color(p.active_text).font_weight(crate::theme::MEDIUM))
                    .when(!active, |el| el.hover(|st| st.bg(p.hover).text_color(p.hover_text)))
                    .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.open_settings(s, window, cx)))
                    .when(!found, |el| el.opacity(0.7))
                    .flex_shrink_0()
                    .child(icon_el(s.icon(), 16., if active { p.active_text } else { p.text_faint }))
                    .child(s.label())
            })),
            )
            // Keep the Vault and its upward-opening popover at the bottom on every page.
            .children(self.render_vault_row(false, p, cx).map(|row| div().mb(px(6.)).child(row)))
            .when(section != SettingsSection::About, |el| {
                el.child(
                    div()
                        .px(px(8.))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .text_color(p.text_faint)
                        .child(format!("Komando {VERSION}")),
                )
            })
        };

        let nav = div().w(px(SIDEBAR_WIDTH)).h_full().flex_shrink_0().flex().flex_col().child(nav);

        let content = island(p)
            .id("settings-content")
            .role(gpui::Role::TabPanel)
            .aria_label(if searching { "Search results" } else { section.label() })
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();
        let content = if searching {
            content.child(self.render_settings_results(p.panel(), cx))
        } else {
            self.render_settings_section(section, content, p, cx)
        };

        div()
            .id("settings-page")
            .tab_group()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .gap(px(ISLAND_GAP))
            // The title bar above is the top margin.
            .px(px(ISLAND_GAP))
            .pb(px(ISLAND_GAP))
            // With the sidebar set to expand on hover, Settings keeps its own list in view.
            .when(self.w.sidebar_visible || self.settings.sidebar_auto_hide, |el| el.child(nav))
            .child(content)
            .into_any_element()
    }

    /// `section`'s title and page in `content`, with the buttons that stay below it.
    fn render_settings_section(
        &self,
        section: SettingsSection,
        content: gpui::Stateful<gpui::Div>,
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let body = self.settings_body_revealing(section, p.panel(), cx);
        // Buttons that must stay in view below a long page, such as the import's.
        let footer = match section {
            SettingsSection::Import => self.settings_import_footer(p.panel(), cx),
            _ => None,
        };
        content
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_search.page_scroll)
                    .child(
                div()
                    .max_w(px(760.))
                    .px(px(40.))
                    .py(px(36.))
                    .flex()
                    .flex_col()
                    .gap(px(28.))
                    .when(section != SettingsSection::About, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(22.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(section.label()),
                                )
                                .when(!section.description().is_empty(), |el| {
                                    el.child(div().text_size(px(13.)).text_color(p.text_muted).child(section.description()))
                                }),
                        )
                    })
                    .child(body),
                    ),
            )
            .children(footer.map(|footer| {
                div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(p.border)
                    .child(div().max_w(px(760.)).px(px(40.)).py(px(14.)).child(footer))
            }))
    }
}

/// A bordered group of setting rows separated by hairlines.
pub(super) fn group(p: AppPalette, rows: Vec<AnyElement>) -> AnyElement {
    let count = rows.len();
    group_card(p).children(rows.into_iter().enumerate().map(move |(i, row)| group_row(i + 1 == count, row, p))).into_any_element()
}

/// A [`group`] for lists that can be long: only the rows in view are built, by `row` (see
/// [`rows_in_view`]). `adjust` sets what else it needs to know.
pub(super) fn long_group(
    id: impl Into<ElementId>,
    count: usize,
    look: impl std::hash::Hash,
    p: AppPalette,
    row: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static,
    adjust: impl FnOnce(RowsInView) -> RowsInView,
) -> AnyElement {
    let rows = rows_in_view(id, count, look, move |i, window, cx| group_row(i + 1 == count, row(i, window, cx), p).into_any_element());
    group_card(p).child(adjust(rows)).into_any_element()
}

fn group_card(p: AppPalette) -> gpui::Div {
    div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.surface).flex().flex_col()
}

fn group_row(last: bool, row: AnyElement, p: AppPalette) -> gpui::Div {
    div().px(px(18.)).py(px(14.)).when(!last, |el| el.border_b_1().border_color(p.border)).child(row)
}

/// A titled part of a settings page: a small heading over its group.
pub(super) fn settings_block(title: &str, p: AppPalette, content: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(search::found(title, "", div()).px(px(2.)).child(section_label(title, p)))
        .child(content)
        .into_any_element()
}

/// A delete that takes a second click: the first arms it for one item (by id or name), and
/// its button turns into a confirm button under the pointer; the second does it.
#[derive(Default)]
pub(super) struct ConfirmTwice(Option<(String, Instant)>);

impl ConfirmTwice {
    pub(super) fn arm(&mut self, id: String) {
        self.0 = Some((id, Instant::now()));
    }

    pub(super) fn clear(&mut self) {
        self.0 = None;
    }

    pub(super) fn armed_for(&self, id: &str) -> bool {
        self.0.as_ref().is_some_and(|(armed, _)| armed == id)
    }

    /// A click on the confirm button: whether it confirms (and disarms). The button appears
    /// under the pointer, so the second click of a double-click on the first button, within
    /// half a second, must not count as the confirmation.
    pub(super) fn confirm(&mut self) -> bool {
        if self.0.as_ref().is_some_and(|(_, at)| at.elapsed() < Duration::from_millis(500)) {
            return false;
        }
        self.0 = None;
        true
    }
}

/// A setting's name with its explanation below, left out when empty.
fn label_and_hint(p: AppPalette, label: &str, hint: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(div().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(label.to_string()))
        .when(!hint.is_empty(), |el| {
            el.child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(hint.to_string()))
        })
}

/// A setting's name and explanation, for a group's row whose controls go below them.
pub(super) fn stacked(label: &str, hint: &str, p: AppPalette) -> gpui::Div {
    search::found(label, hint, div()).flex().flex_col().gap(px(12.)).child(label_and_hint(p, label, hint))
}

/// Label and explanation above, the control below: for a control too wide to sit beside them.
pub(super) fn setting_row_below(p: AppPalette, label: &str, hint: &str, control: AnyElement) -> AnyElement {
    stacked(label, hint, p).child(div().flex().child(control)).into_any_element()
}

/// Label and explanation on the left, the control on the right.
pub(super) fn setting_row(p: AppPalette, label: &str, hint: &str, control: AnyElement) -> AnyElement {
    search::found(label, hint, div())
        .flex()
        .items_center()
        .gap(px(24.))
        .child(label_and_hint(p, label, hint).flex_1().min_w_0())
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

fn value_label(text: String, p: AppPalette) -> AnyElement {
    div()
        .min_w(px(44.))
        .text_right()
        .font_family(p.mono_family)
        .text_size(px(12.))
        .text_color(p.text_muted)
        .child(text)
        .into_any_element()
}


#[cfg(test)]
mod tests {
    use super::SettingsSection;
    use gpui::AssetSource as _;

    #[test]
    fn every_section_has_a_label_and_an_icon() {
        for section in SettingsSection::ALL {
            assert!(!section.label().is_empty(), "{section:?}");
            let icon = format!("icons/{}.svg", section.icon());
            assert!(crate::Assets.load(&icon).unwrap().is_some(), "{icon}, used by Settings → {}", section.label());
        }
    }
}

/// Tried in a real (headless) window.
#[cfg(all(test, target_os = "linux"))]
mod page_tests {
    use super::{FontNames, Page, SettingsSection};
    use crate::ui::workspace::keyboard_tests::Probe;
    use gpui::{point, px};

    #[test]
    fn another_page_starts_at_its_top() {
        Probe::run(|probe, cx| {
            probe.with(cx, |this, window, cx| this.open_settings(SettingsSection::Terminal, window, cx));
            let scrolled = point(px(0.), px(-50.));
            probe.with(cx, |this, _, _| this.settings_search.page_scroll.set_offset(scrolled));
            probe.with(cx, |this, window, cx| {
                assert_eq!(this.settings_search.page_scroll.offset(), scrolled, "the page is long enough to scroll");
                // Its own entry in the list of pages leaves it where it is.
                this.open_settings(SettingsSection::Terminal, window, cx);
                assert_eq!(this.settings_search.page_scroll.offset(), scrolled);
                this.open_settings(SettingsSection::Appearance, window, cx);
                assert_eq!(this.settings_search.page_scroll.offset().y, px(0.));
            });
        });
    }

    #[test]
    fn leaving_the_page_disarms_removing_a_shell() {
        Probe::run(|probe, cx| {
            probe.with(cx, |this, window, cx| {
                this.open_settings(SettingsSection::Shells, window, cx);
                this.confirm_remove_shell.arm("bash".into());
                assert!(this.confirm_remove_shell.armed_for("bash"));
                this.open_settings(SettingsSection::General, window, cx);
                this.open_settings(SettingsSection::Shells, window, cx);
                assert!(!this.confirm_remove_shell.armed_for("bash"));
            });
        });
    }

    /// The first Escape closes the list and not Settings, which the next one does.
    #[test]
    fn escape_closes_the_font_suggestions_first() {
        Probe::run(|probe, cx| {
            probe.with(cx, |this, window, cx| {
                this.open_settings(SettingsSection::Terminal, window, cx);
                this.font_names = Some(FontNames::new(vec!["Fira Code".into(), "Fira Mono".into()]));
                let input = this.font_input.clone().unwrap();
                input.update(cx, |input, cx| {
                    input.set_value("Fira", window, cx);
                    input.focus(window, cx);
                });
                this.font_suggest = Some(0);
            });
            probe.press("escape", cx);
            probe.with(cx, |this, _, _| {
                assert_eq!(this.font_suggest, None);
                assert!(this.w.page == Page::Settings(SettingsSection::Terminal));
            });
            probe.press("escape", cx);
            probe.with(cx, |this, _, _| assert!(this.w.page == Page::Sessions));
        });
    }
}
