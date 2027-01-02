//! Settings search: the field above the Settings list finds settings on every page by their
//! names and explanations, much as a browser's settings search does.
//!
//! There is no separate list of settings to keep up to date. Every row is built with
//! `setting_row`, `stacked` or `settings_block`, and these report themselves through `found`
//! while a pass is on. A search builds each page once with collection on and keeps the rows it
//! reports. When a result is picked, its page is built with that row named: the row scrolls
//! into view and lights up for a moment.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{Bounds, Div, HighlightStyle, Pixels, StyledText, canvas, point};

use super::*;

/// One setting, or a titled part of a page, as its page shows it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui::workspace) struct Found {
    pub label: String,
    pub hint: String,
    /// Which of the rows called `label` on its page this is, counting from 0.
    pub nth: usize,
}

/// A page with what matched on it. The page can match by its own name with no rows matching.
pub(in crate::ui::workspace) struct SectionHits {
    pub section: SettingsSection,
    pub found: Vec<Found>,
}

/// The search field, what it found, and the result last picked.
#[derive(Default)]
pub(in crate::ui::workspace) struct SettingsSearch {
    input: Option<Entity<InputState>>,
    /// What the field held when it last changed.
    query: String,
    results: Vec<SectionHits>,
    /// The result the arrow keys are on, counting rows only.
    selected: usize,
    results_scroll: ScrollHandle,
    /// The scroll of the page a result is shown on.
    pub(in crate::ui::workspace) page_scroll: ScrollHandle,
    reveal: Option<Reveal>,
    /// Counts picks, so picking the same row again lights it up again.
    picks: usize,
}

impl SettingsSearch {
    /// Whether results are shown instead of a page.
    pub(in crate::ui::workspace) fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// The field is made again in another window, with the same text (see
    /// `Workspace::claim_settings_controls`).
    pub(super) fn forget_input(&mut self) {
        self.input = None;
    }

    /// Whether the field holds anything, spaces included: Escape empties it first.
    pub(in crate::ui::workspace) fn has_text(&self) -> bool {
        !self.query.is_empty()
    }

    /// Whether `section` has something that matches. Every page does while nothing is searched.
    pub(super) fn matches_in(&self, section: SettingsSection) -> bool {
        !self.searching() || self.results.iter().any(|hits| hits.section == section)
    }

    fn rows(&self) -> impl Iterator<Item = (SettingsSection, &Found)> {
        self.results.iter().flat_map(|hits| hits.found.iter().map(move |found| (hits.section, found)))
    }

    fn row_count(&self) -> usize {
        self.results.iter().map(|hits| hits.found.len()).sum()
    }

    /// Where row `row` is among the results list's children: after the heading, and after
    /// each page's name above its rows.
    fn child_of(&self, row: usize) -> usize {
        let mut child = 1;
        let mut left = row;
        for hits in &self.results {
            child += 1;
            if left < hits.found.len() {
                return child + left;
            }
            left -= hits.found.len();
            child += hits.found.len();
        }
        child
    }
}

/// A picked result, waiting on its page.
struct Reveal {
    section: SettingsSection,
    label: String,
    nth: usize,
    pick: usize,
    /// Set until the row has been scrolled into view, once.
    scroll_pending: Rc<Cell<bool>>,
}

/// The picked row, as the page being built needs it.
struct Light {
    label: String,
    nth: usize,
    pick: usize,
    color: Hsla,
    radius: Pixels,
    animate: bool,
    scroll: ScrollHandle,
    scroll_pending: Rc<Cell<bool>>,
}

#[derive(Default)]
struct Pass {
    on: bool,
    /// How many rows of each name the page has shown so far.
    seen: HashMap<String, usize>,
    collected: Option<Vec<Found>>,
    light: Option<Light>,
}

thread_local! {
    static PASS: RefCell<Pass> = RefCell::default();
}

/// Ends a pass even if building the page panics.
struct PassGuard;

impl Drop for PassGuard {
    fn drop(&mut self) {
        PASS.take();
    }
}

fn with_pass<R>(collect: bool, light: Option<Light>, build: impl FnOnce() -> R) -> (R, Option<Vec<Found>>) {
    PASS.with_borrow_mut(|pass| *pass = Pass { on: true, seen: HashMap::new(), collected: collect.then(Vec::new), light });
    let guard = PassGuard;
    let built = build();
    let collected = PASS.with_borrow_mut(|pass| pass.collected.take());
    drop(guard);
    (built, collected)
}

/// Called for every row and titled part as a settings page builds it, with the element it
/// starts from, before any children are added. Outside a pass it hands `el` back as it is.
pub(super) fn found(label: &str, hint: &str, el: Div) -> Div {
    if label.is_empty() {
        return el;
    }
    PASS.with_borrow_mut(|pass| {
        if !pass.on {
            return el;
        }
        let seen = pass.seen.entry(label.to_string()).or_default();
        let nth = *seen;
        *seen += 1;
        if let Some(found) = pass.collected.as_mut() {
            found.push(Found { label: label.to_string(), hint: hint.to_string(), nth });
            return el;
        }
        match &pass.light {
            Some(light) if light.label == label && light.nth == nth => light.apply(el),
            _ => el,
        }
    })
}

impl Light {
    /// A tint behind the row that fades after a moment, and the row scrolled into view.
    fn apply(&self, el: Div) -> Div {
        let color = self.color;
        let tint = div().absolute().top(px(-8.)).bottom(px(-8.)).left(px(-10.)).right(px(-10.)).rounded(self.radius).bg(color);
        let tint = if self.animate {
            tint.with_animation(("settings-reveal", self.pick), Animation::new(REVEAL_GLOW), move |el, t| el.bg(color.opacity(glow(t))))
                .into_any_element()
        } else {
            tint.into_any_element()
        };
        let (scroll, pending) = (self.scroll.clone(), self.scroll_pending.clone());
        el.relative()
            .child(tint)
            .child(canvas(move |bounds, window, _| scroll_into_view(&scroll, bounds, &pending, window), |_, _, _, _| {}).absolute().size_full())
    }
}

/// How long a picked row stays lit, fade included.
const REVEAL_GLOW: Duration = Duration::from_millis(2400);

/// How lit a picked row is, `t` of the way through: fully for a while, then fading out.
fn glow(t: f32) -> f32 {
    let x = ((t - 0.4) / 0.6).clamp(0., 1.);
    1. - x * x * (3. - 2. * x)
}

/// Scroll the page so `row` shows, a little below the top, unless all of it is in view.
/// The page has been laid out by now, so this takes effect on the next frame.
fn scroll_into_view(scroll: &ScrollHandle, row: Bounds<Pixels>, pending: &Cell<bool>, window: &mut Window) {
    if !pending.replace(false) {
        return;
    }
    let view = scroll.bounds();
    if row.top() >= view.top() && row.bottom() <= view.bottom() {
        return;
    }
    let offset = scroll.offset();
    let max = scroll.max_offset();
    let y = (offset.y - (row.top() - view.top()) + px(24.)).clamp(-max.y, px(0.));
    scroll.set_offset(point(offset.x, y));
    window.on_next_frame(|window, _| window.refresh());
}

/// The words of a query, each to be found somewhere. ASCII case is ignored, which keeps byte
/// offsets the same for highlighting.
fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(|word| word.to_ascii_lowercase()).collect()
}

fn has_all(texts: &[&str], words: &[String]) -> bool {
    let texts: Vec<String> = texts.iter().map(|text| text.to_ascii_lowercase()).collect();
    words.iter().all(|word| texts.iter().any(|text| text.contains(word.as_str())))
}

/// Where the words appear in `text`, merged where they overlap.
fn ranges(text: &str, words: &[String]) -> Vec<Range<usize>> {
    let lower = text.to_ascii_lowercase();
    let mut ranges: Vec<Range<usize>> =
        words.iter().flat_map(|word| lower.match_indices(word.as_str()).map(|(at, _)| at..at + word.len()).collect::<Vec<_>>()).collect();
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// What matches `query` on each page, in page order. A row matches when every word is in its
/// name, its explanation or its page's name; a page matches by its name and description.
fn search(pages: Vec<(SettingsSection, Vec<Found>)>, query: &str) -> Vec<SectionHits> {
    let words = words(query);
    if words.is_empty() {
        return vec![];
    }
    pages
        .into_iter()
        .filter_map(|(section, found)| {
            let found: Vec<Found> =
                found.into_iter().filter(|f| has_all(&[&f.label, &f.hint, section.label()], &words)).collect();
            let page_matches = has_all(&[section.label(), section.description()], &words);
            (page_matches || !found.is_empty()).then_some(SectionHits { section, found })
        })
        .collect()
}

/// `text` with the words marked.
fn marked(text: &str, words: &[String], mark: HighlightStyle) -> StyledText {
    StyledText::new(text.to_string()).with_highlights(ranges(text, words).into_iter().map(|range| (range, mark)))
}

impl Workspace {
    pub(super) fn ensure_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_search.input.is_some() {
            return;
        }
        let query = self.settings_search.query.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings").default_value(query));
        let sub = cx.subscribe_entered(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                let query = input.read(cx).value().to_string();
                this.search_settings(query, cx);
            }
            InputEvent::PressEnter { .. } => {
                let row = this.settings_search.selected;
                this.open_search_result(row, window, cx);
            }
            _ => {}
        });
        self._subscriptions.push(sub);
        self.settings_search.input = Some(input);
    }

    fn search_settings(&mut self, query: String, cx: &mut Context<Self>) {
        if query == self.settings_search.query {
            return;
        }
        // Shown secrets don't stay on screen behind the results, as with another page.
        self.vault_revealed.clear();
        self.confirm_delete_set.clear();
        self.confirm_remove_shell.clear();
        let results = if query.trim().is_empty() {
            vec![]
        } else {
            let pages = crate::perf::time("settings search", || self.collect_settings(cx));
            search(pages, &query)
        };
        let search = &mut self.settings_search;
        search.query = query;
        search.results = results;
        search.selected = 0;
        search.reveal = None;
        search.results_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Every page's rows, as each would show them now.
    fn collect_settings(&self, cx: &mut Context<Self>) -> Vec<(SettingsSection, Vec<Found>)> {
        let p = cx.global::<Appearance>().app.panel();
        SettingsSection::ALL
            .into_iter()
            .map(|section| {
                let (_, found) = with_pass(true, None, || self.settings_body(section, p, cx));
                (section, found.unwrap_or_default())
            })
            .collect()
    }

    /// Builds `section`'s page, with the row a result was picked for lit and scrolled to.
    pub(super) fn settings_body_revealing(&self, section: SettingsSection, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let search = &self.settings_search;
        let light = search.reveal.as_ref().filter(|reveal| reveal.section == section).map(|reveal| Light {
            label: reveal.label.clone(),
            nth: reveal.nth,
            pick: reveal.pick,
            color: p.brand.opacity(if p.dark { 0.22 } else { 0.14 }),
            radius: p.corner(8.),
            animate: !cx.reduce_motion(),
            scroll: search.page_scroll.clone(),
            scroll_pending: reveal.scroll_pending.clone(),
        });
        if light.is_none() {
            return self.settings_body(section, p, cx);
        }
        with_pass(false, light, || self.settings_body(section, p, cx)).0
    }

    /// Empties the search, as leaving the results for a page does.
    pub(in crate::ui::workspace) fn clear_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = &mut self.settings_search;
        search.query.clear();
        search.results.clear();
        search.selected = 0;
        search.reveal = None;
        if let Some(input) = search.input.clone()
            && !input.read(cx).value().is_empty()
        {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Ctrl+F (Cmd+F) on the Settings page: into the search field, its text selected.
    pub(in crate::ui::workspace) fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.settings_search.input.clone() {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
    }

    fn open_search_result(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((section, found)) = self.settings_search.rows().nth(row).map(|(section, found)| (section, found.clone())) else {
            // Nothing but pages matched: Enter opens the first.
            if let Some(section) = self.settings_search.results.first().map(|hits| hits.section) {
                self.open_settings(section, window, cx);
            }
            return;
        };
        self.open_settings(section, window, cx);
        let search = &mut self.settings_search;
        search.picks += 1;
        search.reveal = Some(Reveal {
            section,
            label: found.label,
            nth: found.nth,
            pick: search.picks,
            scroll_pending: Rc::new(Cell::new(true)),
        });
    }

    fn move_search_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let search = &mut self.settings_search;
        let count = search.row_count();
        if count == 0 {
            return;
        }
        search.selected = if down { (search.selected + 1).min(count - 1) } else { search.selected.saturating_sub(1) };
        search.results_scroll.scroll_to_item(search.child_of(search.selected));
        cx.notify();
    }

    /// The search field, in the Settings card above the list of pages.
    pub(super) fn render_settings_search(&self, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.settings_search.input.clone()?;
        let empty = input.read(cx).value().is_empty();
        let shortcut = if cfg!(target_os = "macos") { "Cmd F" } else { "Ctrl F" };
        let field = Input::new(&input).prefix(icon_el("search", 14., p.text_faint)).cleanable(true);
        let field = if empty { field.suffix(kbd(shortcut, p)) } else { field };
        Some(
            div()
                .id("settings-search")
                .flex_shrink_0()
                // The arrow keys move through the results while typing.
                .capture_key_down(cx.listener_in(|this, event: &KeyDownEvent, _, cx| {
                    let key = event.keystroke.key.as_str();
                    if matches!(key, "up" | "down") && this.settings_search.searching() && !event.keystroke.modifiers.modified() {
                        this.move_search_selection(key == "down", cx);
                        cx.stop_propagation();
                    }
                }))
                .child(field)
                .into_any_element(),
        )
    }

    /// What the search found, in place of a page.
    pub(super) fn render_settings_results(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let search = &self.settings_search;
        let words = words(&search.query);
        let query = search.query.trim();
        let count = search.row_count();
        let mark = HighlightStyle { background_color: Some(p.brand.opacity(if p.dark { 0.3 } else { 0.2 })), ..Default::default() };
        let summary = match (count, search.results.is_empty()) {
            (0, true) => format!("No settings match “{query}”. Try another word, such as font or theme."),
            (0, false) => format!("No settings match “{query}”, but these pages do."),
            (1, _) => format!("1 setting matches “{query}”."),
            (n, _) => format!("{n} settings match “{query}”."),
        };
        let mut children = vec![
            div()
                .max_w(px(RESULTS_WIDTH))
                .pb(px(16.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child("Search results"))
                .child(div().id("settings-results-summary").role(gpui::Role::Status).text_size(px(13.)).text_color(p.text_muted).child(summary))
                .into_any_element(),
        ];
        let mut row = 0;
        for (i, hits) in search.results.iter().enumerate() {
            let section = hits.section;
            children.push(
                div()
                    .id(("settings-result-page", i))
                    .role(gpui::Role::Link)
                    .aria_label(format!("Open {}", section.label()))
                    .tab_index(0)
                    .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                    .max_w(px(RESULTS_WIDTH))
                    .when(i > 0, |el| el.mt(px(14.)))
                    .mb(px(2.))
                    .h(px(28.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(p.corner(8.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(crate::theme::MEDIUM)
                    .text_color(p.text_muted)
                    .hover(|s| s.text_color(p.text))
                    .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.open_settings(section, window, cx)))
                    .child(icon_el(section.icon(), 14., p.text_faint))
                    .child(marked(section.label(), &words, mark))
                    .into_any_element(),
            );
            for found in &hits.found {
                let index = row;
                let selected = index == search.selected;
                children.push(
                    div()
                        .id(("settings-result", index))
                        .role(gpui::Role::ListBoxOption)
                        .aria_label(format!("{}, {}", found.label, section.label()))
                        .aria_selected(selected)
                        .max_w(px(RESULTS_WIDTH))
                        .px(px(12.))
                        .py(px(9.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .rounded(p.corner(8.))
                        .cursor_pointer()
                        .when(selected, |el| el.bg(p.hover))
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.open_search_result(index, window, cx)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(crate::theme::MEDIUM)
                                        .text_color(if selected { p.hover_text } else { p.text })
                                        .child(marked(&found.label, &words, mark)),
                                )
                                .when(!found.hint.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(17.))
                                            .text_color(p.text_muted)
                                            .line_clamp(2)
                                            .child(marked(&found.hint, &words, mark)),
                                    )
                                }),
                        )
                        .child(icon_el("chevron-right", 14., if selected { p.text_muted } else { p.text_faint }))
                        .into_any_element(),
                );
                row += 1;
            }
        }
        div()
            .id("settings-results")
            .role(gpui::Role::ListBox)
            .aria_label("Search results")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&search.results_scroll)
            .px(px(40.))
            .py(px(36.))
            .flex()
            .flex_col()
            .children(children)
            .into_any_element()
    }
}

/// As wide as a settings page's text column.
const RESULTS_WIDTH: f32 = 680.;

#[cfg(test)]
mod tests {
    use super::*;

    fn found(label: &str, hint: &str, nth: usize) -> Found {
        Found { label: label.into(), hint: hint.into(), nth }
    }

    #[test]
    fn every_word_must_appear_in_the_name_explanation_or_page() {
        let pages = vec![
            (SettingsSection::General, vec![found("Restore tabs on start", "Reopens the tabs.", 0)]),
            (SettingsSection::Terminal, vec![found("Font", "Empty uses the bundled font.", 0), found("Font size", "", 0), found("Blinking cursor", "", 0)]),
            (SettingsSection::Appearance, vec![found("Terminal font size", "While presenting.", 0)]),
            (SettingsSection::Vault, vec![found("Lock the vault after", "", 0)]),
        ];
        let labels = |query: &str| -> Vec<(SettingsSection, Vec<String>)> {
            search(pages.clone(), query).into_iter().map(|h| (h.section, h.found.into_iter().map(|f| f.label).collect())).collect()
        };
        assert_eq!(labels("FONT size"), [
            (SettingsSection::Terminal, vec!["Font size".to_string()]),
            (SettingsSection::Appearance, vec!["Terminal font size".to_string()]),
        ]);
        // "terminal" names the page, so every row on it counts.
        assert_eq!(labels("terminal font")[0], (SettingsSection::Terminal, vec!["Font".to_string(), "Font size".to_string()]));
        assert_eq!(labels("reopens"), [(SettingsSection::General, vec!["Restore tabs on start".to_string()])]);
        // A page's name counts for every row on it.
        assert_eq!(labels("general"), [(SettingsSection::General, vec!["Restore tabs on start".to_string()])]);
        // A page found by its description alone is listed with no rows.
        assert_eq!(labels("encrypted"), [(SettingsSection::Vault, vec![])]);
        assert!(labels("   ").is_empty());
        assert!(labels("zzz").is_empty());
    }

    #[test]
    fn matches_are_marked_once_where_words_overlap() {
        let words = words("font ON");
        // "on" is inside both "font"s too.
        assert_eq!(ranges("Font weight on bold font", &words), [0..4, 12..14, 20..24]);
        assert_eq!(ranges("Font weight", &words), vec![0..4]);
        assert!(ranges("Cursor", &words).is_empty());
    }

    #[test]
    fn rows_report_themselves_only_during_a_pass() {
        let row = |label: &str| super::found(label, "hint", div());
        row("Outside");
        let (_, collected) = with_pass(true, None, || {
            row("Theme");
            row("Theme");
            row("");
            row("Font");
        });
        assert_eq!(collected.unwrap(), [found("Theme", "hint", 0), found("Theme", "hint", 1), found("Font", "hint", 0)]);
        PASS.with_borrow(|pass| assert!(!pass.on, "the pass ends with the page"));
    }

    #[test]
    fn the_arrow_keys_find_a_row_among_the_list_children() {
        let search = SettingsSearch {
            results: vec![
                SectionHits { section: SettingsSection::General, found: vec![found("a", "", 0), found("b", "", 0)] },
                SectionHits { section: SettingsSection::About, found: vec![] },
                SectionHits { section: SettingsSection::Terminal, found: vec![found("c", "", 0)] },
            ],
            ..Default::default()
        };
        // Heading, General, a, b, About, Terminal, c.
        assert_eq!(search.child_of(0), 2);
        assert_eq!(search.child_of(1), 3);
        assert_eq!(search.child_of(2), 6);
    }
}
