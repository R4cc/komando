//! Settings → Highlight rules: Highlight Sets and their rules.

use super::*;

impl Workspace {
    pub(super) fn settings_highlights(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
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
                            .hover(move |s| s.bg(p.danger.opacity(0.12)))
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
                                // Neutral when on: the selection color is an accent in some themes.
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
                            .child(format!("{} enabled.", crate::ui::widgets::plural(self.active_rule_count(), "rule"))),
                    )
                    .child(
                        button("hl-new-set", "New set", ButtonKind::Primary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_set_form(None, window, cx))),
                    )
                    .child(
                        button("hl-import", "Import sets…", ButtonKind::Secondary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.import_highlights(window, cx))),
                    ),
            )
            .child(div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.background).child(list))
            .children(skipped)
            .into_any_element()
    }
}
