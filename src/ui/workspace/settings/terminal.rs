//! Settings → Terminal: font, cursor, scrollback, the minimap and command history, and
//! applying them to open terminals.

use super::*;

/// Where the minimap goes.
pub(in crate::ui::workspace) const MINIMAP_PLACEMENTS: [(MinimapPlacement, &str); 2] =
    [(MinimapPlacement::Beside, "Beside output"), (MinimapPlacement::Over, "Over output")];

/// How long the pointer rests at the right edge before the overlaid minimap opens, in ms.
const MINIMAP_DELAYS: [(u32, &str); 5] = [(0, "None"), (150, "0.15 s"), (300, "0.3 s"), (600, "0.6 s"), (1000, "1 s")];

const SCROLLBACK_CHOICES: [(usize, &str); 4] = [(10_000, "10k"), (50_000, "50k"), (100_000, "100k"), (500_000, "500k")];

/// Which terminal font weight a field sets; the index of its field in `weight_inputs`.
#[derive(Clone, Copy)]
pub(super) enum FontWeightKind {
    Regular = 0,
    Bold = 1,
}

impl FontWeightKind {
    pub(super) fn default(self) -> u16 {
        let defaults = Settings::default();
        match self {
            Self::Regular => defaults.font_weight,
            Self::Bold => defaults.bold_font_weight,
        }
    }
}

/// Installed font names, paired with the lowercase spelling used for sorting and searching.
pub(in crate::ui::workspace) struct FontNames(Vec<(String, String)>);

impl FontNames {
    pub(super) fn new(names: Vec<String>) -> Self {
        let mut names: Vec<_> = names.into_iter().filter(|n| !n.starts_with('.')).map(|n| (n.to_lowercase(), n)).collect();
        names.sort_unstable();
        names.dedup();
        Self(names)
    }

    /// Up to ten suggestions, prefixes first. An exact match has nothing left to complete.
    pub(super) fn matches(&self, query: &str) -> impl Iterator<Item = String> {
        let q = query.trim().to_lowercase();
        let start = self.0.partition_point(|(lower, _)| lower < &q);
        let complete = q.is_empty() || self.0.get(start).is_some_and(|(lower, _)| lower == &q);
        let prefix = q.clone();
        let prefixes = self.0[start..].iter().take_while(move |(lower, _)| lower.starts_with(&prefix));
        let others = self.0.iter().filter(move |(lower, _)| lower.contains(&q) && !lower.starts_with(&q));
        prefixes.chain(others).take(if complete { 0 } else { 10 }).map(|(_, name)| name.clone())
    }
}

impl Workspace {
    pub(super) fn font_weight_of(&self, kind: FontWeightKind) -> u16 {
        match kind {
            FontWeightKind::Regular => self.settings.font_weight,
            FontWeightKind::Bold => self.settings.bold_font_weight,
        }
    }

    /// Use a terminal font weight, and show it in its field (as Reset needs). Whether it
    /// changed, and so was saved.
    pub(super) fn set_font_weight(&mut self, kind: FontWeightKind, weight: u16, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(inputs) = &self.weight_inputs {
            let input = inputs[kind as usize].clone();
            if input.read(cx).value() != weight.to_string() {
                input.update(cx, |i, cx| i.set_value(weight.to_string(), window, cx));
            }
        }
        if self.font_weight_of(kind) == weight {
            return false;
        }
        match kind {
            FontWeightKind::Regular => self.settings.font_weight = weight,
            FontWeightKind::Bold => self.settings.bold_font_weight = weight,
        }
        self.save_appearance(window, cx);
        true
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
                    .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                        this.set_font_weight(kind, kind.default(), window, cx);
                    })),
            )
            .into_any_element()
    }

    /// Push terminal behavior settings into every open session.
    pub(in crate::ui::workspace) fn apply_terminal_settings(&mut self, cx: &mut Context<Self>) {
        let pointer = self.settings.pointer.clone();
        let windows_selection = self.settings.windows_selection;
        let option_as_meta = self.settings.option_as_meta;
        let predictive_echo = self.settings.predictive_echo;
        let auto_reconnect = self.settings.auto_reconnect;
        let cursor_shape = self.settings.cursor_shape;
        let cursor_blink = self.settings.cursor_blink;
        let rail = self.settings.command_rail;
        let history = self.keeps_command_history();
        let minimap_overlay = self.settings.minimap_placement == MinimapPlacement::Over;
        let minimap_delay = std::time::Duration::from_millis(self.settings.minimap_delay_ms.into());
        for entry in &self.sessions {
            let ssh = matches!(entry.kind(), SessionKind::Ssh { .. });
            let files_only = matches!(entry.kind(), SessionKind::Files { .. } | SessionKind::Ftp { .. });
            let echoes = entry.kind().predicts_typing();
            let reconnects = entry.kind().reconnects_by_itself();
            let in_split = self.sessions.in_split(entry.id());
            let minimap = !files_only && self.minimap_shown(in_split);
            let Some(view) = entry.ui.view.terminal() else { continue };
            view.update(cx, |v, cx| {
                v.pointer = pointer.clone();
                v.windows_selection = windows_selection;
                v.option_as_meta = option_as_meta;
                v.set_predictive_echo(if echoes { predictive_echo } else { crate::model::PredictiveEcho::Off });
                v.set_auto_reconnect(reconnects && auto_reconnect, cx);
                v.set_cursor(cursor_shape, cursor_blink);
                v.command_rail = !files_only && rail;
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
    pub(in crate::ui::workspace) fn minimap_shown(&self, in_split: bool) -> bool {
        self.settings.minimap && (self.settings.minimap_in_split || !in_split)
    }

    /// Tell each terminal whether it is in the remembered split, after the split changed: it
    /// hides or shows its minimap (see `minimap_shown`) and offers Close split view.
    pub(in crate::ui::workspace) fn sync_split_views(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn settings_terminal(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let scrollback = self.settings.scrollback_lines;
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
        let text_and_cursor = group(
            p,
            vec![
                setting_row(
                    p,
                    "Font",
                    &format!("Empty uses the bundled font, {}.", crate::theme::TERMINAL_FONT),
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
                    "100 to 900. Regular is 400.",
                    self.font_weight_control(FontWeightKind::Regular, p, cx),
                ),
                setting_row(
                    p,
                    "Bold font weight",
                    "Bold is 700.",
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
            ],
        );
        let output = group(
            p,
            vec![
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
                    "Beside takes a column of its own. Over opens when the pointer rests at the right edge.",
                    placement_choice,
                )
            }))
            .chain((minimap && placement == MinimapPlacement::Over).then(|| {
                setting_row(
                    p,
                    "Minimap hover delay",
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
            .collect(),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Text and cursor", p, text_and_cursor))
            .child(settings_block("Scrollback and navigation", p, output))
            .child(settings_block("Command history", p, self.command_history_settings(p, cx)))
            .into_any_element()
    }

    /// Settings → Terminal → Command history: whether commands are kept, and deleting them all.
    fn command_history_settings(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let history = self.keeps_command_history();
        let history_hosts = crate::history::hosts_with_history(&self.data_dir);
        group(
            p,
            vec![
                setting_row(
                    p,
                    "Keep command history",
                    "Saves the commands you type in SSH sessions, per host on this PC. Right-click a host to see it. \
                     Commands typed after a space are skipped.",
                    Self::managed_switch(
                        crate::policy::current().disable_command_history,
                        "command-history",
                        "Keep command history",
                        history,
                        p,
                        cx,
                        |s, on| s.command_history = on,
                        Self::apply_terminal_settings,
                    ),
                ),
                setting_row(
                    p,
                    "Saved command history",
                    "Plain text on this PC, like a shell's history.",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(div().text_size(px(13.)).text_color(p.text_muted).child(crate::ui::widgets::plural(history_hosts, "host")))
                        .child(
                            crate::ui::widgets::button_enabled("delete-all-history", "Delete all", ButtonKind::Secondary, history_hosts > 0, p)
                                .when(history_hosts > 0, |el| {
                                    el.on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.confirm_delete_all_history(cx)))
                                }),
                        )
                        .into_any_element(),
                ),
            ],
        )
    }

    /// The font field with the installed fonts that match what is typed in a list under it:
    /// a click, or the arrow keys and Enter (or Tab), takes one; Escape closes it.
    fn font_field(&self, input: Option<AnyElement>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let query = self.font_input.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
        let matches = match (self.font_suggest, &self.font_names) {
            (Some(_), Some(names)) => names.matches(&query).collect(),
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
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener_in(move |this, _, window, cx| {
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
            .capture_key_down(cx.listener_in(move |this, event: &gpui::KeyDownEvent, window, cx| {
                let Some(i) = this.font_suggest.filter(|_| count > 0) else { return };
                match event.keystroke.key.as_str() {
                    "down" => this.font_suggest = Some((i + 1).min(count - 1)),
                    "up" => this.font_suggest = Some(i.saturating_sub(1)),
                    "tab" => {
                        let query = this.font_input.as_ref().map(|f| f.read(cx).value().to_string()).unwrap_or_default();
                        if let Some(name) = this.font_names.as_ref().and_then(|names| names.matches(&query).nth(i)) {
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

    /// Escape in the font field: closes the list of suggestions, if one shows. The window asks
    /// this before Escape closes Settings.
    pub(in crate::ui::workspace) fn close_font_suggestions(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(_), Some(input), Some(names)) = (self.font_suggest, &self.font_input, &self.font_names) else { return false };
        let shown = names.matches(&input.read(cx).value()).next().is_some();
        if shown {
            self.font_suggest = None;
            cx.notify();
        }
        shown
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
            self.show_toast("Saved the terminal font.", cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod font_matches_tests {
    use super::FontNames;

    #[test]
    fn fonts_starting_with_the_text_come_first() {
        let names = ["Fira Mono", "Cascadia Code", "Fira Code", "JetBrains Mono", "Source Code Pro", ".Mono", "Fira Mono"];
        let fonts = FontNames::new(names.map(String::from).into());
        let matches = |q| fonts.matches(q).collect::<Vec<_>>();
        assert_eq!(matches("fira"), ["Fira Code", "Fira Mono"]);
        assert_eq!(matches("code"), ["Cascadia Code", "Fira Code", "Source Code Pro"]);
        assert_eq!(matches("MONO"), ["Fira Mono", "JetBrains Mono"]);
        assert!(matches("  ").is_empty());
        assert!(matches("fira code").is_empty(), "already complete");
    }

    #[test]
    fn prefixes_come_before_earlier_substrings_and_the_list_is_limited() {
        let mut names: Vec<_> = (0..20).map(|i| format!("A Mono {i:02}")).collect();
        names.push("Mono Ä".into());
        let fonts = FontNames::new(names);
        let hits: Vec<_> = fonts.matches(" mono ").collect();
        assert_eq!(hits.len(), 10);
        assert_eq!(hits[0], "Mono Ä");
        assert_eq!(hits[9], "A Mono 08");
        assert!(fonts.matches("MONO ä").next().is_none());
    }
}
