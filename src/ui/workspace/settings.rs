//! The Settings page: a full-window page with category navigation on the left.
//! Sessions keep running behind it; Esc or "Back to sessions" returns to them.

use std::sync::OnceLock;

use super::*;
use crate::model::{AppIcon, MinimapPlacement};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsSection {
    Appearance,
    Terminal,
    MouseClipboard,
    FileBrowser,
    RemoteDesktop,
    Shells,
    Highlights,
    Import,
    Vault,
    Security,
    About,
}

impl SettingsSection {
    pub const ALL: [SettingsSection; 11] = [
        Self::Appearance,
        Self::Terminal,
        Self::MouseClipboard,
        Self::FileBrowser,
        Self::RemoteDesktop,
        Self::Shells,
        Self::Highlights,
        Self::Import,
        Self::Vault,
        Self::Security,
        Self::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::MouseClipboard => "Mouse & clipboard",
            Self::FileBrowser => "File browser",
            Self::RemoteDesktop => "Remote desktop",
            Self::Shells => "Local shells",
            Self::Highlights => "Highlights",
            Self::Import => "Import",
            Self::Vault => "Vault",
            Self::Security => "Security",
            Self::About => "About",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Appearance => "palette",
            Self::Terminal => "square-terminal",
            Self::MouseClipboard => "mouse-pointer-click",
            Self::FileBrowser => "folder-open",
            Self::RemoteDesktop => "monitor",
            Self::Shells => "terminal",
            Self::Highlights => "highlighter",
            Self::Import => "import",
            Self::Vault => "key-round",
            Self::Security => "shield",
            Self::About => "info",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Appearance => "",
            Self::Terminal => "",
            Self::MouseClipboard => "",
            Self::FileBrowser => "",
            Self::RemoteDesktop => "Each host sets up its own desktop in its form.",
            Self::Shells => "The shells listed at the top of the sidebar.",
            Self::Highlights => "Rules apply top to bottom; the first match wins.",
            Self::Import => "Passwords and keys stay behind. Nothing is saved until you confirm the review.",
            Self::Vault => "Passwords and keys saved for your hosts, encrypted with your master password.",
            Self::Security => "",
            Self::About => "",
        }
    }
}

/// Where the minimap goes.
pub(super) const MINIMAP_PLACEMENTS: [(MinimapPlacement, &str); 2] =
    [(MinimapPlacement::Beside, "Beside output"), (MinimapPlacement::Over, "Over output")];
/// How long the pointer rests at the right edge before the overlaid minimap opens, in ms.
const MINIMAP_DELAYS: [(u32, &str); 5] = [(0, "None"), (150, "0.15 s"), (300, "0.3 s"), (600, "0.6 s"), (1000, "1 s")];
const SCROLLBACK_CHOICES: [(usize, &str); 4] = [(10_000, "10k"), (50_000, "50k"), (100_000, "100k"), (500_000, "500k")];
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
pub(super) fn auto_lock_label(minutes: u32) -> String {
    match AUTO_LOCK_CHOICES.iter().find(|(m, _)| *m == minutes) {
        Some((_, label)) => label.to_string(),
        None if minutes.is_multiple_of(60) => format!("{} h", minutes / 60),
        None => format!("{minutes} min"),
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Settings → Local shells: the fields that add a shell, or edit the one named in `editing`.
pub struct ShellEditor {
    name: Entity<InputState>,
    program: Entity<InputState>,
    args: Entity<InputState>,
    icon: Option<String>,
    icon_query: Entity<InputState>,
    editing: Option<String>,
    error: Option<String>,
}

fn logo(icon: AppIcon) -> &'static crate::ui::artwork::Artwork {
    static DARK: OnceLock<crate::ui::artwork::Artwork> = OnceLock::new();
    static LIGHT: OnceLock<crate::ui::artwork::Artwork> = OnceLock::new();
    match icon {
        AppIcon::Dark => DARK.get_or_init(|| crate::ui::artwork::Artwork::png(include_bytes!("../../../assets/icon.png"), 0., 0.)),
        AppIcon::Light => LIGHT.get_or_init(|| crate::ui::artwork::Artwork::png(include_bytes!("../../../assets/icon-light.png"), 0., 0.)),
    }
}


/// Which terminal font weight a field sets; the index of its field in `weight_inputs`.
#[derive(Clone, Copy)]
enum FontWeightKind {
    Regular = 0,
    Bold = 1,
}

impl FontWeightKind {
    fn default(self) -> u16 {
        let defaults = Settings::default();
        match self {
            Self::Regular => defaults.font_weight,
            Self::Bold => defaults.bold_font_weight,
        }
    }
}

impl Workspace {
    pub(super) fn open_settings(&mut self, section: SettingsSection, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_settings_controls(window, cx);
        // Shown secrets don't stay on screen behind another page.
        self.vault_revealed.clear();
        self.overlay = None;
        self.confirm_delete_set.clear();
        self.page = Page::Settings(section);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Sessions;
        self.vault_revealed.clear();
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Sliders and inputs keep their own state, so they are created once and reused.
    fn ensure_settings_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                let sub = cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| match event {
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
            let sub = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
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
            let sub = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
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
            let sub = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
                // Typing opens the installed fonts that match; Enter takes the one picked.
                if matches!(event, InputEvent::Change | InputEvent::Focus) {
                    if this.font_names.is_none() {
                        let mut names = window.text_system().all_font_names();
                        names.retain(|n| !n.starts_with('.'));
                        names.sort_by_key(|n| n.to_lowercase());
                        names.dedup();
                        this.font_names = Some(names);
                    }
                    this.font_suggest = Some(0);
                    cx.notify();
                }
                if let (InputEvent::PressEnter { .. }, Some(i)) = (event, this.font_suggest) {
                    let query = input.read(cx).value().to_string();
                    if let Some(name) = font_matches(this.font_names.as_deref().unwrap_or_default(), &query).get(i).cloned() {
                        input.update(cx, |f, cx| f.set_value(name, window, cx));
                    }
                }
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.font_suggest = None;
                    let value = input.read(cx).value().trim().to_string();
                    let family = if value.is_empty() { Settings::default().font_family } else { value };
                    if family != this.settings.font_family {
                        this.settings.font_family = family;
                        this.save_appearance(window, cx);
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
                let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let text = input.read(cx).value().to_string();
                        match crate::model::parse_font_weight(&text) {
                            Some(weight) => this.set_font_weight(kind, weight, window, cx),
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
        let sub = cx.subscribe_in(&slider, window, move |this, _, event: &SliderEvent, window, cx| match event {
            SliderEvent::Change(value) => change(this, value.end().round().clamp(min, max), window, cx),
            SliderEvent::Release(_) => this.save_settings(cx),
        });
        self._subscriptions.push(sub);
        slider
    }

    fn font_weight_of(&self, kind: FontWeightKind) -> u16 {
        match kind {
            FontWeightKind::Regular => self.settings.font_weight,
            FontWeightKind::Bold => self.settings.bold_font_weight,
        }
    }

    /// Use a terminal font weight, and show it in its field (as Reset needs).
    fn set_font_weight(&mut self, kind: FontWeightKind, weight: u16, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(inputs) = &self.weight_inputs {
            let input = inputs[kind as usize].clone();
            if input.read(cx).value() != weight.to_string() {
                input.update(cx, |i, cx| i.set_value(weight.to_string(), window, cx));
            }
        }
        if self.font_weight_of(kind) == weight {
            return;
        }
        match kind {
            FontWeightKind::Regular => self.settings.font_weight = weight,
            FontWeightKind::Bold => self.settings.bold_font_weight = weight,
        }
        self.save_appearance(window, cx);
    }

    /// A font weight field with its Reset button.
    fn font_weight_control(&self, kind: FontWeightKind, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let input = self.weight_inputs.as_ref().map(|inputs| Input::new(&inputs[kind as usize]).into_any_element());
        let id = match kind {
            FontWeightKind::Regular => "reset-font-weight",
            FontWeightKind::Bold => "reset-bold-font-weight",
        };
        div()
            .w(px(260.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().children(input))
            .child(
                button(id, "Reset", ButtonKind::Secondary, p)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.set_font_weight(kind, kind.default(), window, cx))),
            )
            .into_any_element()
    }

    /// Push terminal behaviour settings into every open session.
    pub(super) fn apply_terminal_settings(&mut self, cx: &mut Context<Self>) {
        let pointer = self.settings.pointer.clone();
        let windows_selection = self.settings.windows_selection;
        let option_as_meta = self.settings.option_as_meta;
        let cursor_shape = self.settings.cursor_shape;
        let cursor_blink = self.settings.cursor_blink;
        let rail = self.settings.command_rail;
        let history = self.settings.command_history;
        let minimap_overlay = self.settings.minimap_placement == MinimapPlacement::Over;
        let minimap_delay = std::time::Duration::from_millis(self.settings.minimap_delay_ms.into());
        for entry in &self.sessions {
            let ssh = matches!(entry.kind(), SessionKind::Ssh { .. });
            let in_split = self.sessions.in_split(entry.id());
            let minimap = self.minimap_shown(in_split);
            let Some(view) = entry.ui.view.terminal() else { continue };
            view.update(cx, |v, cx| {
                v.pointer = pointer.clone();
                v.windows_selection = windows_selection;
                v.option_as_meta = option_as_meta;
                v.set_cursor(cursor_shape, cursor_blink);
                v.command_rail = rail;
                v.command_history = history && ssh;
                v.minimap = minimap;
                v.minimap_overlay = minimap_overlay;
                v.minimap_delay = minimap_delay;
                v.in_split = in_split;
                cx.notify();
            });
        }
        self.save_settings(cx);
        cx.notify();
    }

    /// Whether a terminal shows its minimap: in Split View only with Minimap in split view on.
    pub(super) fn minimap_shown(&self, in_split: bool) -> bool {
        self.settings.minimap && (self.settings.minimap_in_split || !in_split)
    }

    /// Tell each terminal whether it is in the remembered split, after the split changed: it
    /// hides or shows its minimap (see `minimap_shown`) and offers Close split view.
    pub(super) fn sync_split_views(&mut self, cx: &mut Context<Self>) {
        for entry in &self.sessions {
            let Some(view) = entry.ui.view.terminal() else { continue };
            let in_split = self.sessions.in_split(entry.id());
            let minimap = self.minimap_shown(in_split);
            if view.read(cx).in_split != in_split || view.read(cx).minimap != minimap {
                view.update(cx, |v, cx| {
                    v.in_split = in_split;
                    v.minimap = minimap;
                    cx.notify();
                });
            }
        }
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
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                set(&mut this.settings, !on);
                then(this, cx);
            }))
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

    /// Save a new lock-after time, and keep a remembered unlock in step with it.
    pub(super) fn save_auto_lock(&mut self, cx: &mut Context<Self>) {
        self.save_settings(cx);
        self.sync_remembered_unlock_with_notice(cx);
        cx.notify();
    }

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

    /// For settings that only need writing to disk and the page redrawn.
    pub(super) fn save_settings_and_notify(&mut self, cx: &mut Context<Self>) {
        self.save_settings(cx);
        cx.notify();
    }

    /// Hand a changed Minimize to tray to the tray icon (Windows only), and save it.
    pub(super) fn apply_minimize_to_tray(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if let Some(tray) = &self.tray {
            tray.set_enabled(self.settings.minimize_to_tray);
        }
        self.save_settings_and_notify(cx);
    }

    pub(super) fn render_settings(&self, section: SettingsSection, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let nav = {
        let p = p.navigation();
        island(p)
            .id("settings-navigation")
            .role(gpui::Role::TabList)
            .aria_label("Settings")
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink_0()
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
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_settings(window, cx)))
                    .child(icon_el("arrow-left", 15., p.text_muted))
                    .child(div().flex_1().child("Back to sessions"))
                    .child(kbd("Esc", p)),
            )
            .child(div().px(px(8.)).pt(px(4.)).pb(px(6.)).child(section_label("Settings", p)))
            .children(SettingsSection::ALL.into_iter().map(|s| {
                let active = s == section;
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
                    .when(active, |el| el.bg(p.active).text_color(p.active_text).font_weight(FontWeight::MEDIUM))
                    .when(!active, |el| el.hover(|st| st.bg(p.hover).text_color(p.hover_text)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_settings(s, window, cx)))
                    .child(icon_el(s.icon(), 16., if active { p.active_text } else { p.text_faint }))
                    .child(s.label())
            }))
            .child(div().flex_1())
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

        let body = {
        let p = p.panel();
        match section {
            SettingsSection::Appearance => self.settings_appearance(p, cx),
            SettingsSection::Terminal => self.settings_terminal(p, cx),
            SettingsSection::MouseClipboard => self.settings_mouse_clipboard(p, cx),
            SettingsSection::FileBrowser => self.settings_file_browser(p, cx),
            SettingsSection::RemoteDesktop => self.settings_remote_desktop(p, cx),
            SettingsSection::Shells => self.settings_shells(p, cx),
            SettingsSection::Highlights => self.settings_highlights(p, cx),
            SettingsSection::Import => self.settings_import(p, cx),
            SettingsSection::Vault => self.settings_vault(p, cx),
            SettingsSection::Security => self.settings_security(p, cx),
            SettingsSection::About => self.settings_about(p, cx),
        }
        };
        // Buttons that must stay in view below a long page, such as the import's.
        let footer = match section {
            SettingsSection::Import => self.settings_import_footer(p.panel(), cx),
            _ => None,
        };
        let content = island(p)
            .id("settings-content")
            .role(gpui::Role::TabPanel)
            .aria_label(section.label())
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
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
            }));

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
            .when(self.sidebar_visible || self.settings.sidebar_auto_hide, |el| el.child(nav))
            .child(content)
            .into_any_element()
    }

    fn settings_appearance(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let app = self.settings.app_theme;
        let term = self.settings.terminal_theme;
        let blur = self.settings.background_blur;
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
        // Windows 11 only (`platform::SUPPORTS_BACKDROP`): elsewhere there is no backdrop to blur.
        if crate::platform::SUPPORTS_BACKDROP {
            window_rows.push(setting_row(
                p,
                "Background blur",
                "Lets the blurred desktop show through the window.",
                switch("blur-toggle".into(), "Background blur", blur, p)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.set_background_blur(!blur, window, cx)))
                    .into_any_element(),
            ));
        }
        if blur && crate::platform::SUPPORTS_BACKDROP {
            window_rows.push(setting_row(
                p,
                "Blur intensity",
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
            "Reopens the terminal tabs that were open when Komando closed.",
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
                    "Fills the screen, so the terminal gets all of it.",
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

    fn settings_terminal(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let scrollback = self.settings.scrollback_lines;
        let windows_selection = self.settings.windows_selection;
        let option_as_meta = self.settings.option_as_meta;
        let cursor_blink = self.settings.cursor_blink;
        use crate::model::TerminalCursor;
        const CURSOR_SHAPES: [(TerminalCursor, &str); 3] =
            [(TerminalCursor::Line, "Line"), (TerminalCursor::Block, "Block"), (TerminalCursor::Underline, "Underline")];
        let cursor_choice = Self::setting_choice(
            "cursor-shape",
            &CURSOR_SHAPES,
            self.settings.cursor_shape,
            p,
            cx,
            |s, shape| s.cursor_shape = shape,
            Self::apply_terminal_settings,
        );
        let rail = self.settings.command_rail;
        let minimap = self.settings.minimap;
        let placement = self.settings.minimap_placement;
        let delay = self.settings.minimap_delay_ms;
        let minimap_in_split = self.settings.minimap_in_split;
        let placement_choice = Self::setting_choice(
            "minimap-placement",
            &MINIMAP_PLACEMENTS,
            placement,
            p,
            cx,
            |s, placement| s.minimap_placement = placement,
            Self::apply_terminal_settings,
        );
        let delay_choice =
            Self::setting_choice("minimap-delay", &MINIMAP_DELAYS, delay, p, cx, |s, ms| s.minimap_delay_ms = ms, Self::apply_terminal_settings);
        let font_slider = self.font_slider.clone().map(|s| Slider::new(&s).into_any_element());
        let font_input = self.font_input.clone().map(|i| Input::new(&i).into_any_element());
        let scrollback_choice = Self::setting_choice(
            "scrollback",
            &SCROLLBACK_CHOICES,
            scrollback,
            p,
            cx,
            |s, lines| s.scrollback_lines = lines,
            |this, cx| {
                this.save_settings(cx);
                cx.notify();
            },
        );
        group(
            p,
            vec![
                setting_row(
                    p,
                    "Font",
                    "Empty uses the theme’s font. Press Enter to apply.",
                    self.font_field(font_input, p, cx),
                ),
                setting_row(
                    p,
                    "Font size",
                    "",
                    div()
                        .w(px(260.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(div().flex_1().children(font_slider))
                        .child(value_label(format!("{} px", self.settings.font_size), p))
                        .into_any_element(),
                ),
                setting_row(
                    p,
                    "Font weight",
                    "100 to 900. Regular is 400. Press Enter to apply.",
                    self.font_weight_control(FontWeightKind::Regular, p, cx),
                ),
                setting_row(
                    p,
                    "Bold font weight",
                    "For bold text. Bold is 700.",
                    self.font_weight_control(FontWeightKind::Bold, p, cx),
                ),
                setting_row(
                    p,
                    "Cursor shape",
                    "",
                    cursor_choice,
                ),
                setting_row(
                    p,
                    "Blinking cursor",
                    "",
                    Self::setting_switch("cursor-blink", "Blinking cursor", cursor_blink, p, cx, |s, on| s.cursor_blink = on, Self::apply_terminal_settings),
                ),
                setting_row(
                    p,
                    "Windows-style keyboard selection",
                    "Select output with Shift+arrows and Ctrl+A, as in a text field. Replaces the shell's shortcuts for these keys.",
                    Self::setting_switch(
                        "windows-selection",
                        "Windows-style keyboard selection",
                        windows_selection,
                        p,
                        cx,
                        |s, on| s.windows_selection = on,
                        Self::apply_terminal_settings,
                    ),
                ),
                setting_row(
                    p,
                    "Scrollback",
                    "Applies to new sessions.",
                    scrollback_choice,
                ),
                setting_row(
                    p,
                    "Command rail",
                    "Marks each command at the left edge. Click one to jump back to it.",
                    Self::setting_switch("command-rail", "Command rail", rail, p, cx, |s, on| s.command_rail = on, Self::apply_terminal_settings),
                ),
                setting_row(
                    p,
                    "Minimap",
                    "",
                    Self::setting_switch("minimap", "Minimap", minimap, p, cx, |s, on| s.minimap = on, Self::apply_terminal_settings),
                ),
            ]
            .into_iter()
            .chain(minimap.then(|| {
                setting_row(
                    p,
                    "Minimap placement",
                    if placement == MinimapPlacement::Beside {
                        "Takes its own column, so the terminal is a little narrower."
                    } else {
                        "Opens over the output when the pointer rests at the right edge."
                    },
                    placement_choice,
                )
            }))
            .chain((minimap && placement == MinimapPlacement::Over).then(|| {
                setting_row(
                    p,
                    "Open after",
                    "",
                    delay_choice,
                )
            }))
            .chain(minimap.then(|| {
                setting_row(
                    p,
                    "Minimap in split view",
                    "Off, both sessions of a split view give its room to output.",
                    Self::setting_switch(
                        "minimap-in-split",
                        "Minimap in split view",
                        minimap_in_split,
                        p,
                        cx,
                        |s, on| s.minimap_in_split = on,
                        Self::apply_terminal_settings,
                    ),
                )
            }))
            .chain(cfg!(target_os = "macos").then(|| {
                setting_row(
                    p,
                    "Use Option as Meta key",
                    "Option+B and Option+F move by word in the shell, as Alt does elsewhere. Off, Option types characters such as @ and |.",
                    Self::setting_switch("option-as-meta", "Use Option as Meta key", option_as_meta, p, cx, |s, on| s.option_as_meta = on, Self::apply_terminal_settings),
                )
            }))
            .collect(),
        )
    }

    fn settings_mouse_clipboard(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use crate::model::{LinkClick, RightClick};
        let pointer = &self.settings.pointer;
        // A switch row for one of the pointer settings.
        let toggle = |id: &'static str, label: &'static str, hint: &'static str, on: bool, set: fn(&mut Settings, bool), cx: &mut Context<Self>| {
            setting_row(p, label, hint, Self::setting_switch(id, label, on, p, cx, set, Self::apply_terminal_settings))
        };
        const RIGHT_CLICKS: [(RightClick, &str); 3] =
            [(RightClick::Menu, "Menu"), (RightClick::Paste, "Paste"), (RightClick::CopyOrPaste, "Copy or paste")];
        const LINK_CLICKS: [(LinkClick, &str); 3] =
            [(LinkClick::Ctrl, "Ctrl+click"), (LinkClick::Alt, "Alt+click"), (LinkClick::Click, "Click")];
        let right_click = Self::setting_choice(
            "right-click",
            &RIGHT_CLICKS,
            pointer.right_click,
            p,
            cx,
            |s, click| s.pointer.right_click = click,
            Self::apply_terminal_settings,
        );
        let link_click = Self::setting_choice(
            "link-click",
            &LINK_CLICKS,
            pointer.link_click,
            p,
            cx,
            |s, click| s.pointer.link_click = click,
            Self::apply_terminal_settings,
        );
        let right_click_hint = match pointer.right_click {
            RightClick::Menu => "",
            RightClick::Paste => "Ctrl+right-click opens the menu.",
            RightClick::CopyOrPaste => "Copies the selection if there is one, otherwise pastes. Ctrl+right-click opens the menu.",
        };
        let link_hint = match pointer.link_click {
            LinkClick::Click => "Dragging over a link still selects it. Ctrl+click also works in programs that use the mouse.",
            _ => "",
        };
        let separators = self.word_separators_input.clone().map(|i| Input::new(&i).font_family(p.mono_family).into_any_element());
        let mouse = group(
            p,
            vec![
                setting_row(p, "Right-click", right_click_hint, right_click),
                toggle("middle-click-paste", "Middle-click pastes", "", pointer.middle_click_paste, |s, on| s.pointer.middle_click_paste = on, cx),
                setting_row(
                    p,
                    "Word boundaries",
                    "A double-click selects up to these characters. Leave empty for the defaults.",
                    div().w(px(220.)).children(separators).into_any_element(),
                ),
                setting_row(p, "Open links with", link_hint, link_click),
            ],
        );
        let mut clipboard_rows =
            vec![toggle("copy-on-select", "Copy when selecting", "", pointer.copy_on_select, |s, on| s.pointer.copy_on_select = on, cx)];
        // Only Windows: gpui can't put HTML beside the text on the macOS or Linux clipboard.
        if cfg!(windows) {
            clipboard_rows.push(toggle(
                "copy-formatting",
                "Copy colors and styles",
                "Pasting into documents, mail or chat keeps the terminal's look. Plain-text programs get the text.",
                pointer.copy_formatting,
                |s, on| s.pointer.copy_formatting = on,
                cx,
            ));
        }
        clipboard_rows.extend([
            toggle(
                "trim-copied",
                "Trim copied text",
                "Leaves out spaces and blank lines at the start and end.",
                pointer.trim_copied,
                |s, on| s.pointer.trim_copied = on,
                cx,
            ),
            toggle(
                "paste-confirm",
                "Confirm multi-line paste",
                "Each line may run as a command.",
                pointer.confirm_multiline_paste,
                |s, on| s.pointer.confirm_multiline_paste = on,
                cx,
            ),
            toggle(
                "paste-single-line",
                "Paste as one line",
                "Line breaks in pasted text become spaces.",
                pointer.paste_single_line,
                |s, on| s.pointer.paste_single_line = on,
                cx,
            ),
            toggle(
                "bracketed-paste",
                "Bracketed paste",
                "Shells that support it treat a paste as text, so nothing runs until you press Enter.",
                pointer.bracketed_paste,
                |s, on| s.pointer.bracketed_paste = on,
                cx,
            ),
        ]);
        let clipboard = group(p, clipboard_rows);
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Mouse", p, mouse))
            .child(settings_block("Clipboard", p, clipboard))
            .into_any_element()
    }

    fn settings_file_browser(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (rename, copy_to, move_to) =
            (self.settings.sftp_menu_rename, self.settings.sftp_menu_copy_to, self.settings.sftp_menu_move_to);
        group(
            p,
            vec![
                setting_row(
                    p,
                    "\"Rename\" in the menu",
                    "F2 renames either way.",
                    Self::setting_switch(
                        "sftp-menu-rename",
                        "Rename in the menu",
                        rename,
                        p,
                        cx,
                        |s, on| s.sftp_menu_rename = on,
                        Self::apply_sftp_menu_settings,
                    ),
                ),
                setting_row(
                    p,
                    "\"Copy to…\" in the menu",
                    "",
                    Self::setting_switch(
                        "sftp-menu-copy-to",
                        "Copy to in the menu",
                        copy_to,
                        p,
                        cx,
                        |s, on| s.sftp_menu_copy_to = on,
                        Self::apply_sftp_menu_settings,
                    ),
                ),
                setting_row(
                    p,
                    "\"Move to…\" in the menu",
                    "",
                    Self::setting_switch(
                        "sftp-menu-move-to",
                        "Move to in the menu",
                        move_to,
                        p,
                        cx,
                        |s, on| s.sftp_menu_move_to = on,
                        Self::apply_sftp_menu_settings,
                    ),
                ),
            ],
        )
    }

    fn settings_remote_desktop(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (fit, shared) = (self.settings.rdp_fit_desktop, self.settings.vnc_shared);
        let trusted = std::fs::read_to_string(self.data_dir.join(crate::desktop::trust::FILE))
            .map(|text| text.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(0);
        group(
            p,
            vec![
                setting_row(
                    p,
                    "RDP: fit the desktop to the window",
                    "Applies from the next connection.",
                    Self::setting_switch(
                        "rdp-fit-desktop",
                        "Fit RDP desktops to the window",
                        fit,
                        p,
                        cx,
                        |s, on| s.rdp_fit_desktop = on,
                        Self::save_settings_and_notify,
                    ),
                ),
                setting_row(
                    p,
                    "VNC: share the desktop",
                    "Off disconnects other viewers. Applies from the next connection.",
                    Self::setting_switch("vnc-shared", "Share VNC desktops", shared, p, cx, |s, on| s.vnc_shared = on, Self::save_settings_and_notify),
                ),
                setting_row(
                    p,
                    "Trusted RDP certificates",
                    &match trusted {
                        0 => "None yet.".to_string(),
                        1 => "1 server.".to_string(),
                        n => format!("{n} servers."),
                    },
                    button("rdp-forget-certificates", "Forget all", ButtonKind::Secondary, p)
                        .when(trusted == 0, |el| el.opacity(0.5).cursor_default().hover(|s| s).active(|s| s))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if trusted > 0 {
                                match std::fs::remove_file(this.data_dir.join(crate::desktop::trust::FILE)) {
                                    Ok(()) => this.show_toast("Trusted RDP certificates forgotten.", cx),
                                    Err(err) => this.show_toast(format!("Could not forget the certificates: {err}"), cx),
                                }
                            }
                        }))
                        .into_any_element(),
                ),
            ],
        )
    }

    fn apply_sftp_menu_settings(&mut self, cx: &mut Context<Self>) {
        let extras = self.sftp_menu_extras();
        for browser in self.sessions.iter().filter_map(|s| s.ui.browser.clone()) {
            browser.update(cx, |b, _| b.menu_extras = extras);
        }
        self.save_settings(cx);
        cx.notify();
    }

    fn settings_security(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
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

    fn settings_about(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let data_dir = self.data_dir.clone();
        let path: SharedString = self.data_dir.display().to_string().into();
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    // Use the same scale-aware, antialiased edge treatment as theme artwork.
                    .child(
                        div()
                            .size(px(72.))
                            .child(logo(self.settings.app_icon).element(72.)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(wordmark(24., p.text))
                            .child(div().text_size(px(13.)).text_color(p.text_muted).child(format!("Version {VERSION}"))),
                    ),
            )
            .child(group(
                p,
                vec![
                    // Where the code, issues and releases are (the repository updates come from).
                    setting_row(
                        p,
                        "Source code",
                        &format!("github.com/{}", crate::update::REPO),
                        icon_text_button("open-repo", "external-link", "Open on GitHub", ButtonKind::Secondary, p)
                            .flex_shrink_0()
                            .on_click(|_: &ClickEvent, _, cx| cx.open_url(&format!("https://github.com/{}", crate::update::REPO)))
                            .into_any_element(),
                    ),
                    div()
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
                                .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child("Data folder"))
                                // A path: monospace, on one line, cut off at the end rather than wrapped.
                                .child(
                                    div()
                                        .id("data-path")
                                        .font_family(p.mono_family)
                                        .text_size(px(12.))
                                        .text_color(p.text_muted)
                                        .truncate()
                                        .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                                        .child(self.data_dir.display().to_string()),
                                ),
                        )
                        .child(
                            button("open-data", "Open folder", ButtonKind::Secondary, p)
                                .flex_shrink_0()
                                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_with_system(&data_dir))),
                        )
                        .into_any_element(),
                    setting_row(
                        p,
                        "Anonymous daily ping",
                        super::onboarding::USAGE_PING_HINT,
                        Self::setting_switch(
                            "usage-ping",
                            "Anonymous daily ping",
                            self.settings.usage_ping,
                            p,
                            cx,
                            |s, on| s.usage_ping = on,
                            Self::save_settings_and_notify,
                        ),
                    ),
                    setting_row(
                        p,
                        "Welcome tour",
                        "",
                        button("replay-tour", "Show again", ButtonKind::Secondary, p)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.start_tour(window, cx)))
                            .into_any_element(),
                    ),
                ],
            ))
            .child(self.render_updates(p, cx))
            .into_any_element()
    }

    // ---- local shells ------------------------------------------------------------------

    /// Change the standalone shells on a copy of the Library and keep it only once it is saved,
    /// so a failed write leaves what is shown matching what is on disk. `false` when it failed.
    fn change_shells(&mut self, change: impl FnOnce(&mut Library), cx: &mut Context<Self>) -> bool {
        let mut library = self.library.clone();
        change(&mut library);
        let saved = self.commit_library(library);
        if let Err(err) = &saved {
            self.show_toast(err.clone(), cx);
        }
        cx.notify();
        saved.is_ok()
    }

    fn toggle_shell_hidden(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_shells(
            |library| {
                if let Some(shell) = library.standalone_shells_mut().iter_mut().find(|s| s.name == name) {
                    shell.hidden = !shell.hidden;
                }
            },
            cx,
        );
    }

    fn remove_shell(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.change_shells(|library| library.standalone_shells_mut().retain(|s| s.name != name), cx) {
            return;
        }
        if self.shell_editor.as_ref().is_some_and(|e| e.editing.as_deref() == Some(name)) {
            self.clear_shell_editor(window, cx);
        }
    }

    fn restore_detected_shells(&mut self, cx: &mut Context<Self>) {
        self.change_shells(Library::restore_detected_shells, cx);
    }

    fn new_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_shell_editor(window, cx);
        self.confirm_remove_shell.clear();
        self.overlay = Some(Overlay::ShellForm);
        if let Some(editor) = &self.shell_editor {
            editor.name.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    /// Open the form with a shell to edit it.
    fn edit_shell(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.library.standalone_shells().into_iter().find(|s| s.name == name) else { return };
        let Some(editor) = self.shell_editor.as_mut() else { return };
        editor.editing = Some(shell.name.clone());
        editor.icon = shell.icon.clone();
        editor.error = None;
        editor.icon_query.update(cx, |f, cx| f.set_value("", window, cx));
        let (n, prog, args) = (editor.name.clone(), editor.program.clone(), editor.args.clone());
        n.update(cx, |f, cx| f.set_value(shell.name.clone(), window, cx));
        prog.update(cx, |f, cx| f.set_value(shell.program.clone(), window, cx));
        args.update(cx, |f, cx| f.set_value(shell.args_line(), window, cx));
        self.overlay = Some(Overlay::ShellForm);
        n.update(cx, |f, cx| f.focus(window, cx));
        cx.notify();
    }

    pub(super) fn clear_shell_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.shell_editor.as_mut() else { return };
        editor.editing = None;
        editor.icon = None;
        editor.icon_query.update(cx, |f, cx| f.set_value("", window, cx));
        editor.error = None;
        for input in [editor.name.clone(), editor.program.clone(), editor.args.clone()] {
            input.update(cx, |f, cx| f.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Add the shell in the form, or save the changes to the one being edited.
    fn save_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::ShellForm)) {
            return;
        }
        let Some(editor) = self.shell_editor.as_ref() else { return };
        let name = editor.name.read(cx).value().trim().to_string();
        let program = editor.program.read(cx).value().trim().to_string();
        let args = model::split_args(editor.args.read(cx).value().as_ref());
        let editing = editor.editing.clone();
        let icon = editor.icon.clone();
        let error = if name.is_empty() {
            Some("Give the shell a name.".to_string())
        } else if program.is_empty() {
            Some(if cfg!(windows) {
                "Enter the program to start, such as wsl.exe or the path to bash.exe.".to_string()
            } else {
                "Enter the program to start, such as bash or the path to one.".to_string()
            })
        } else if self.library.standalone_shells().iter().any(|s| s.name == name && Some(&s.name) != editing.as_ref()) {
            Some(format!("There is already a shell called {name}."))
        } else {
            None
        };
        if let Some(error) = error {
            if let Some(editor) = self.shell_editor.as_mut() {
                editor.error = Some(error);
            }
            cx.notify();
            return;
        }
        let mut library = self.library.clone();
        let shells = library.standalone_shells_mut();
        match editing.as_ref().and_then(|old| shells.iter_mut().find(|s| s.name == *old)) {
            Some(shell) => {
                shell.name = name.clone();
                shell.program = program;
                shell.args = args;
                shell.icon = icon.clone();
            }
            None => shells.push(LocalShell { name: name.clone(), program, args, icon, hidden: false }),
        }
        // Nothing changes, and the form stays open with what was typed, until it is on disk.
        if let Err(err) = self.commit_library(library) {
            if let Some(editor) = self.shell_editor.as_mut() {
                editor.error = Some(err);
            }
            cx.notify();
            return;
        }
        let saved = self.library.standalone_shells().into_iter().find(|s| s.name == name);
        // Open Sessions follow the change: they stay under the shell, and reconnect with it.
        if let (Some(old), Some(saved)) = (editing, saved) {
            let (old_key, new_key) = (ItemKey::Shell { project: None, name: old }, ItemKey::Shell { project: None, name });
            self.sessions.move_item(&old_key, &new_key, &saved.name, Some(SessionKind::Local { shell: saved.clone() }));
            if self.collapsed_items.remove(&old_key) {
                self.collapsed_items.insert(new_key);
            }
        }
        self.close_overlay(window, cx);
    }

    fn browse_shell_program(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use program".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(editor) = this.shell_editor.as_ref() else { return };
                let (program, name) = (editor.program.clone(), editor.name.clone());
                program.update(cx, |f, cx| f.set_value(path.display().to_string(), window, cx));
                // Suggest a name from the file when there is none yet.
                if name.read(cx).value().trim().is_empty()
                    && let Some(stem) = path.file_stem()
                {
                    name.update(cx, |f, cx| f.set_value(stem.to_string_lossy().to_string(), window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn settings_shells(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let shells = self.library.standalone_shells();
        let shown = shells.iter().filter(|s| !s.hidden).count();
        let mut list = div().flex().flex_col().gap(px(2.)).p(px(6.));
        if shells.is_empty() {
            list = list.child(
                div()
                    .p(px(16.))
                    .text_size(px(13.))
                    .text_color(p.text_faint)
                    .child("No local shells. Add a local shell, or restore the ones found on this PC."),
            );
        }
        let editing = self.shell_editor.as_ref().and_then(|e| e.editing.clone());
        for shell in &shells {
            let name = shell.name.clone();
            let (n_toggle, n_edit, n_remove, n_confirm) = (name.clone(), name.clone(), name.clone(), name.clone());
            let confirming = self.confirm_remove_shell.armed_for(&name);
            let icon = crate::icons::shell_icon(shell);
            let command = format!("{} {}", shell.program, shell.args_line()).trim().to_string();
            let open = self.sessions_of(&ItemKey::Shell { project: None, name: name.clone() }).count();
            let detail = match open {
                0 => command,
                1 => format!("{command} · 1 session open"),
                n => format!("{command} · {n} sessions open"),
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("shell-{name}")))
                    .min_h(px(52.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .rounded(p.corner(8.))
                    .when(editing.as_deref() == Some(name.as_str()), |el| el.bg(p.active))
                    .child(div().when(shell.hidden, |el| el.opacity(0.5)).child(icon_el(icon, 18., shell_icon_color(icon, p))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if shell.hidden { p.text_muted } else { p.text })
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(p.text_faint).truncate().child(detail)),
                    )
                    .child(
                        icon_button(SharedString::from(format!("shell-edit-{name}")), "pencil", p)
                            .aria_label(format!("Edit shell: {name}"))
                            .tooltip(|window, cx| Tooltip::new("Edit").build(window, cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.confirm_remove_shell.clear();
                                this.edit_shell(&n_edit, window, cx);
                            })),
                    )
                    // Removing takes a second click, like deleting a highlight set.
                    .child(if confirming {
                        button(SharedString::from(format!("shell-remove-{name}")), "Remove", ButtonKind::Danger, p)
                            .h(px(28.))
                            .w(px(84.))
                            .justify_center()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if this.confirm_remove_shell.confirm() {
                                    this.remove_shell(&n_confirm, window, cx);
                                }
                            }))
                            .into_any_element()
                    } else {
                        icon_button(SharedString::from(format!("shell-remove-{name}")), "trash", p)
                            .aria_label(format!("Remove shell: {name}"))
                            .tooltip(|window, cx| Tooltip::new("Remove").build(window, cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.confirm_remove_shell.arm(n_remove.clone());
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("shell-show-{name}")))
                            .tooltip(|window, cx| Tooltip::new("Show in sidebar").build(window, cx))
                            .child(
                                switch(SharedString::from(format!("shell-toggle-{name}")), format!("Show {name} in the sidebar"), !shell.hidden, p)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.confirm_remove_shell.clear();
                                        this.toggle_shell_hidden(&n_toggle, cx);
                                    })),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(p.text_faint)
                            .child(format!("{shown} of {} shown in the sidebar. A hidden shell is still found by search.", shells.len())),
                    )
                    .child(
                        button("shells-add", "Add local shell", ButtonKind::Primary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_shell(window, cx))),
                    )
                    .child(
                        button("shells-restore", "Restore detected shells", ButtonKind::Secondary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restore_detected_shells(cx))),
                    ),
            )
            .child(div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.background).child(list))
            .into_any_element()
    }

    pub(super) fn render_shell_form(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = self.shell_editor.as_ref() else {
            return div().into_any_element();
        };
        let title = if editor.editing.is_some() { "Edit local shell" } else { "Add local shell" };
        let program_field = div()
            .flex()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(Input::new(&editor.program)))
            .child(
                button("shell-browse", "Browse…", ButtonKind::Secondary, p)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.browse_shell_program(window, cx))),
            )
            .into_any_element();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(form_field("Name", None, Input::new(&editor.name).into_any_element(), p))
            .child(form_field("Program", Some(if cfg!(windows) { "A program on the PATH, such as wsl.exe, or the full path to one." } else { "A program on the PATH, such as bash, or the full path to one." }), program_field, p))
            .child(form_field("Arguments", Some("Optional. Put an argument with spaces in double quotes."), Input::new(&editor.args).into_any_element(), p))
            .child(form_field(
                "Icon",
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(button("shell-icon-auto", "Automatic", if editor.icon.is_none() { ButtonKind::Secondary } else { ButtonKind::Ghost }, p).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(editor) = this.shell_editor.as_mut() {
                                editor.icon = None;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(icon_picker(&editor.icon_query, editor.icon.as_deref().unwrap_or(""), p.brand, p, cx, |this, icon| {
                        if let Some(editor) = this.shell_editor.as_mut() {
                            editor.icon = Some(icon);
                        }
                    }))
                    .into_any_element(),
                p,
            ))
            .into_any_element();
        div()
            .id("shell-form-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .tab_group()
            .w(px(560.))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().p(px(24.)).pr(px(52.)).flex_shrink_0().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
            .child(div().id("shell-form-body").flex_1().min_h_0().overflow_y_scroll().px(px(24.)).pb(px(22.)).child(body))
            .child(
                div()
                    .p(px(16.))
                    .border_t_1()
                    .border_color(p.border)
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .when_some(editor.error.clone(), |el, error| el.child(super::forms::form_error(error, p)))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                button("shell-cancel", "Cancel", ButtonKind::Ghost, p)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_overlay(window, cx))),
                            )
                            .child(
                                button("shell-save", if editor.editing.is_some() { "Save" } else { "Add shell" }, ButtonKind::Primary, p)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.save_shell(window, cx))),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn settings_highlights(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let term = cx.global::<Appearance>().term.clone();
        let term_bg = crate::theme::rgb_to_hsla(term.background);
        let expanded = self.highlights_expanded.clone();
        let mut list = div().flex().flex_col().gap(px(2.)).p(px(6.));
        if self.highlights.is_empty() {
            list = list.child(
                div()
                    .p(px(16.))
                    .text_size(px(13.))
                    .text_color(p.text_faint)
                    .child("No highlight sets. Create a set and add rules to it, or import a set from a .json file."),
            );
        }
        for set in &self.highlights {
            let on = !self.settings.disabled_highlight_sets.contains(&set.id);
            let open = expanded.as_deref() == Some(set.id.as_str());
            let enabled_rules = set.keywords.iter().filter(|k| k.enabled).count();
            let confirming = self.confirm_delete_set.armed_for(&set.id);
            let (id_toggle, id_export, id_delete, id_open, id_rename) =
                (set.id.clone(), set.id.clone(), set.id.clone(), set.id.clone(), set.id.clone());
            list = list.child(
                div()
                    .id(SharedString::from(format!("hl-set-{}", set.id)))
                    .role(gpui::Role::Button)
                    .aria_label(format!("Highlight set: {}", set.name))
                    .aria_expanded(open)
                    .tab_index(0)
                    .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                    .h(px(48.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(p.corner(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.confirm_delete_set.clear();
                        this.highlights_expanded =
                            if this.highlights_expanded.as_deref() == Some(id_open.as_str()) { None } else { Some(id_open.clone()) };
                        cx.notify();
                    }))
                    .child(icon_el(if open { "chevron-down" } else { "chevron-right" }, 14., p.text_faint))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(p.text).truncate().child(set.name.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.text_faint)
                                    .child(match set.keywords.len() {
                                        1 => format!("{enabled_rules} of 1 rule on"),
                                        n => format!("{enabled_rules} of {n} rules on"),
                                    }),
                            ),
                    )
                    .child(
                        icon_button(SharedString::from(format!("hl-rename-{}", set.id)), "pencil", p)
                            .aria_label(format!("Rename highlight set: {}", set.name))
                            .tooltip(|window, cx| Tooltip::new("Rename").build(window, cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_set_form(Some(id_rename.clone()), window, cx);
                            })),
                    )
                    .child(
                        icon_button(SharedString::from(format!("hl-export-{}", set.id)), "download", p)
                            .aria_label(format!("Export highlight set: {}", set.name))
                            .tooltip(|window, cx| Tooltip::new("Export").build(window, cx))
                            .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.confirm_delete_set.clear();
                                this.export_highlight_set(&id_export, window, cx);
                            },
                        )),
                    )
                    // Deleting a whole set can't be undone, so it takes a second click.
                    .child(if confirming {
                        button(SharedString::from(format!("hl-delete-{}", set.id)), "Delete set", ButtonKind::Danger, p)
                            .h(px(28.))
                            .w(px(96.))
                            .justify_center()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                if this.confirm_delete_set.confirm() {
                                    this.delete_highlight_set(&id_delete, cx);
                                }
                            }))
                            .into_any_element()
                    } else {
                        icon_button(SharedString::from(format!("hl-delete-{}", set.id)), "trash", p)
                            .aria_label(format!("Delete highlight set: {}", set.name))
                            .tooltip(|window, cx| Tooltip::new("Delete set").build(window, cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.confirm_delete_set.arm(id_delete.clone());
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .child(switch(SharedString::from(format!("hl-toggle-{}", set.id)), format!("Enable highlight set: {}", set.name), on, p).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.confirm_delete_set.clear();
                            this.toggle_highlight_set(&id_toggle, cx);
                        },
                    ))),
            );
            if !open {
                continue;
            }
            let count = set.keywords.len();
            for (index, rule) in set.keywords.iter().enumerate() {
                let set_id = set.id.clone();
                let (id_edit, id_up, id_down, id_fill) = (set.id.clone(), set.id.clone(), set.id.clone(), set.id.clone());
                let to_hsla = |c: highlight::Rgb8| crate::theme::hex(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32);
                // Drawn as the terminal draws it, fill and all.
                let shown = rule.display(term.dark);
                let fg = shown.fg.map(to_hsla).unwrap_or_else(|| crate::theme::rgb_to_hsla(term.foreground));
                let bg = shown.bg.map(to_hsla).unwrap_or(term_bg);
                let filled = rule.fill() != highlight::Fill::Off;
                let mut flags = vec![];
                if rule.is_regex() {
                    flags.push(("regex", "Regular expression"));
                }
                if rule.case_sensitive() {
                    flags.push(("case-sensitive", "Case-sensitive"));
                }
                // Moving a rule changes which one wins, so the arrows sit with the row; the end
                // ones keep their place, hidden, so every row's controls line up.
                let mover = |id: String, icon: &'static str, label: &'static str, up: bool, possible: bool| {
                    icon_button(SharedString::from(format!("hl-{icon}-{id}-{index}")), icon, p)
                        .size(px(26.))
                        .aria_label(label)
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        // Shown on the row under the pointer: 62 rows of arrows are noise.
                        .map(|el| if possible { el.invisible().group_hover("hl-rule-row", |s| s.visible()) } else { el.invisible() })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.move_highlight_rule(&id, index, up, cx);
                        }))
                };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("hl-rule-{}-{index}", set.id)))
                        .group("hl-rule-row")
                        .role(gpui::Role::Button)
                        .aria_label(format!("Edit highlight rule: {}", rule.text))
                        .tab_index(0)
                        .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                        .h(px(36.))
                        .pl(px(34.))
                        .pr(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(p.corner(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_rule_form(&id_edit, Some(index), window, cx)))
                        // Faded, not the whole row: its switch must stay as clear as the others.
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .when(!rule.enabled, |el| el.opacity(0.45))
                                // The pattern as a chip around its text, shown on the terminal's background.
                                .child(
                                    div().flex_1().min_w_0().flex().child(
                                        div()
                                            .id(SharedString::from(format!("hl-pattern-{}-{index}", set.id)))
                                            // A long pattern is cut short in the chip; the tooltip has all of it.
                                            .tooltip({
                                                let full = rule.text.clone();
                                                move |window, cx| Tooltip::new(full.clone()).build(window, cx)
                                            })
                                            .min_w_0()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(p.corner(5.))
                                            .bg(bg)
                                            .font_family(p.mono_family)
                                            .text_size(px(12.))
                                            .text_color(fg)
                                            .when(rule.bold.unwrap_or(false), |el| el.font_weight(FontWeight::BOLD))
                                            .truncate()
                                            .child(rule.text.clone()),
                                    ),
                                )
                                // What kind of pattern, as quiet icons rather than a chip on every row.
                                .child(div().w(px(40.)).flex().justify_end().gap(px(6.)).children(flags.into_iter().map(|(icon, tip)| {
                                    div()
                                        .id(SharedString::from(format!("hl-flag-{}-{index}-{icon}", set.id)))
                                        .aria_label(tip)
                                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                                        .child(icon_el(icon, 14., p.text_faint))
                                }))),
                        )
                        // Fill on or off without opening the rule: a highlighter pen, lit when on.
                        .child({
                            let tip: SharedString = if filled { "Fill behind matches: on".into() } else { "Fill behind matches: off".into() };
                            let icon_color = if filled { p.text } else { p.text_faint };
                            div()
                                .id(SharedString::from(format!("hl-fill-{}-{index}", set.id)))
                                .role(gpui::Role::Switch)
                                .aria_label(format!("Fill behind matches: {}", rule.text))
                                .aria_toggled(if filled { gpui::Toggled::True } else { gpui::Toggled::False })
                                .tab_index(0)
                                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                                .size(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(p.corner(6.))
                                .cursor_pointer()
                                // Neutral when on: the selection colour is an accent in some themes.
                                .when(filled, |el| el.bg(p.text.opacity(0.12)))
                                // Off, it waits for the pointer like the arrows; on, it stays lit.
                                .when(!filled, |el| el.invisible().group_hover("hl-rule-row", |s| s.visible()))
                                .hover(move |s| s.bg(if filled { p.text.opacity(0.16) } else { p.hover }))
                                .when(!rule.enabled, |el| el.opacity(0.45))
                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_highlight_fill(&id_fill, index, cx);
                                }))
                                .child(icon_el("highlighter", 14., icon_color))
                        })
                        .child(div().flex().child(mover(id_up, "arrow-up", "Move up", true, index > 0)).child(mover(
                            id_down,
                            "arrow-down",
                            "Move down",
                            false,
                            index + 1 < count,
                        )))
                        .child(
                            div().ml(px(2.)).child(
                                small_switch(
                                    SharedString::from(format!("hl-rule-toggle-{}-{index}", set.id)),
                                    format!("Enable highlight rule: {}", rule.text),
                                    rule.enabled,
                                    p,
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_highlight_rule(&set_id, index, cx);
                                })),
                            ),
                        ),
                );
            }
            if set.keywords.is_empty() {
                list = list.child(
                    div().pl(px(34.)).py(px(6.)).text_size(px(12.5)).text_color(p.text_faint).child("No rules in this set yet."),
                );
            }
            let id_add = set.id.clone();
            list = list.child(
                div().pl(px(28.)).pt(px(2.)).pb(px(6.)).flex().child(
                    icon_text_button(SharedString::from(format!("hl-add-rule-{}", set.id)), "plus", "Add rule", ButtonKind::Ghost, p)
                        .aria_label(format!("Add a rule to {}", set.name))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_rule_form(&id_add, None, window, cx))),
                ),
            );
        }
        let skipped = (!self.highlight_skipped.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .text_size(px(12.))
                .text_color(p.warning)
                .child(format!("{} rule(s) can't be used:", self.highlight_skipped.len()))
                .children(
                    self.highlight_skipped
                        .iter()
                        .take(5)
                        .map(|(text, why)| div().text_color(p.text_muted).truncate().child(format!("{text}: {why}"))),
                )
        });
        let (highlighting, full_screen) = (self.settings.highlighting, self.settings.highlight_full_screen);
        let switches = group(
            p,
            std::iter::once(setting_row(
                p,
                "Highlight output",
                "Hosts and projects can turn it off in their settings.",
                Self::setting_switch("highlighting", "Highlight output", highlighting, p, cx, |s, on| s.highlighting = on, |this, cx| {
                    this.save_settings(cx);
                    this.apply_highlights(cx);
                }),
            ))
            .chain(highlighting.then(|| {
                setting_row(
                    p,
                    "Highlight full-screen programs",
                    "Such as vim, htop and less. Off leaves their own colors alone.",
                    Self::setting_switch(
                        "highlight-full-screen",
                        "Highlight full-screen programs",
                        full_screen,
                        p,
                        cx,
                        |s, on| s.highlight_full_screen = on,
                        |this, cx| {
                            this.save_settings(cx);
                            this.apply_highlights(cx);
                        },
                    ),
                )
            }))
            .collect(),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().mb(px(14.)).child(switches))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(p.text_faint)
                            .child(format!("{} active.", crate::ui::widgets::plural(self.active_rule_count(), "rule"))),
                    )
                    .child(
                        button("hl-new-set", "New set", ButtonKind::Primary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_set_form(None, window, cx))),
                    )
                    .child(
                        button("hl-import", "Import…", ButtonKind::Secondary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.import_highlights(window, cx))),
                    ),
            )
            .child(div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.background).child(list))
            .children(skipped)
            .into_any_element()
    }
}

/// A bordered group of setting rows separated by hairlines.
pub(super) fn group(p: AppPalette, rows: Vec<AnyElement>) -> AnyElement {
    let count = rows.len();
    div()
        .rounded(p.corner(12.))
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
        .flex()
        .flex_col()
        .children(rows.into_iter().enumerate().map(move |(i, row)| {
            div()
                .px(px(18.))
                .py(px(14.))
                .when(i + 1 < count, |el| el.border_b_1().border_color(p.border))
                .child(row)
        }))
        .into_any_element()
}

/// A titled part of a settings page: a small heading over its group.
pub(super) fn settings_block(title: &str, p: AppPalette, content: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(div().px(px(2.)).child(section_label(title, p)))
        .child(content)
        .into_any_element()
}

/// Which theme menu: a mode's Theme, or the Terminal Colors of a dark or light terminal.
#[derive(Clone, Copy)]
enum ThemeChoice {
    Theme { dark: bool },
    TerminalColors { dark: bool },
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

/// The saved theme settings while a theme menu shows its entries one by one.
#[derive(Clone)]
pub(super) struct ThemePreview {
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

/// A setting's name with its explanation below, left out when empty.
fn label_and_hint(p: AppPalette, label: &str, hint: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(label.to_string()))
        .when(!hint.is_empty(), |el| {
            el.child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(hint.to_string()))
        })
}

/// A setting's name and explanation, for a group's row whose controls go below them.
pub(super) fn stacked(label: &str, hint: &str, p: AppPalette) -> gpui::Div {
    div().flex().flex_col().gap(px(12.)).child(label_and_hint(p, label, hint))
}

/// Label and explanation above, the control below: for a control too wide to sit beside them.
fn setting_row_below(p: AppPalette, label: &str, hint: &str, control: AnyElement) -> AnyElement {
    stacked(label, hint, p).child(div().flex().child(control)).into_any_element()
}

/// Label and explanation on the left, the control on the right.
pub(super) fn setting_row(p: AppPalette, label: &str, hint: &str, control: AnyElement) -> AnyElement {
    div()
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

/// Installed fonts matching `query`, those starting with it first, at most ten. An exact
/// match alone suggests nothing: there is nothing left to complete.
fn font_matches(names: &[String], query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || names.iter().any(|n| n.to_lowercase() == q) {
        return vec![];
    }
    let (mut starts, mut contains): (Vec<&String>, Vec<&String>) = (vec![], vec![]);
    for name in names {
        let lower = name.to_lowercase();
        if lower.starts_with(&q) {
            starts.push(name);
        } else if lower.contains(&q) {
            contains.push(name);
        }
    }
    starts.into_iter().chain(contains).take(10).cloned().collect()
}

impl Workspace {
    /// The font field with the installed fonts that match what is typed in a list under it:
    /// a click, or the arrow keys and Enter (or Tab), takes one; Escape closes it.
    fn font_field(&self, input: Option<AnyElement>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let query = self.font_input.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
        let matches = match (self.font_suggest, &self.font_names) {
            (Some(_), Some(names)) => font_matches(names, &query),
            _ => vec![],
        };
        let selected = self.font_suggest.unwrap_or(0).min(matches.len().saturating_sub(1));
        let count = matches.len();
        let list = (!matches.is_empty()).then(|| {
            let rows = matches.into_iter().enumerate().map(|(i, name)| {
                let pick = name.clone();
                div()
                    .id(("font-suggestion", i))
                    .role(gpui::Role::ListBoxOption)
                    .aria_selected(i == selected)
                    .px(px(8.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .rounded(p.corner(6.))
                    .text_size(px(13.))
                    .text_color(p.popover_text)
                    .cursor_pointer()
                    .when(i == selected, |el| el.bg(p.hover))
                    .hover(|s| s.bg(p.hover))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.pick_font(pick.clone(), window, cx);
                    }))
                    // Each name in its own face, so the list shows what it offers.
                    .child(div().truncate().font_family(SharedString::from(name.clone())).child(name))
            });
            div().absolute().top_full().left_0().size_0().child(
                deferred(
                    anchored().offset(gpui::point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(
                        div()
                            .id("font-suggestions")
                            .role(gpui::Role::ListBox)
                            .w(px(260.))
                            .p(px(4.))
                            .flex()
                            .flex_col()
                            .rounded(p.corner(8.))
                            .border_1()
                            .border_color(p.border)
                            .bg(p.popover)
                            .shadow_lg()
                            .occlude()
                            .children(rows),
                    ),
                )
                .with_priority(3),
            )
        });
        div()
            .relative()
            .w(px(260.))
            .capture_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                let Some(i) = this.font_suggest.filter(|_| count > 0) else { return };
                match event.keystroke.key.as_str() {
                    "down" => this.font_suggest = Some((i + 1).min(count - 1)),
                    "up" => this.font_suggest = Some(i.saturating_sub(1)),
                    "escape" => this.font_suggest = None,
                    "tab" => {
                        let query = this.font_input.as_ref().map(|f| f.read(cx).value().to_string()).unwrap_or_default();
                        if let Some(name) = font_matches(this.font_names.as_deref().unwrap_or_default(), &query).get(i).cloned() {
                            this.pick_font(name, window, cx);
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .children(input)
            .children(list)
            .into_any_element()
    }

    /// Use a font picked from the suggestions.
    fn pick_font(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.font_suggest = None;
        if let Some(input) = self.font_input.clone() {
            input.update(cx, |f, cx| f.set_value(name.clone(), window, cx));
        }
        if name != self.settings.font_family {
            self.settings.font_family = name;
            self.save_appearance(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod font_matches_tests {
    use super::font_matches;

    #[test]
    fn fonts_starting_with_the_text_come_first() {
        let names: Vec<String> = ["Cascadia Code", "Fira Code", "Fira Mono", "JetBrains Mono", "Source Code Pro"].map(String::from).into();
        assert_eq!(font_matches(&names, "fira"), ["Fira Code", "Fira Mono"]);
        assert_eq!(font_matches(&names, "code"), ["Cascadia Code", "Fira Code", "Source Code Pro"]);
        assert_eq!(font_matches(&names, "MONO"), ["Fira Mono", "JetBrains Mono"]);
        assert!(font_matches(&names, "  ").is_empty());
        assert!(font_matches(&names, "fira code").is_empty(), "already complete");
    }
}
