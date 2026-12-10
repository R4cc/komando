//! A row of tabs when the shown item has more than fit (ADR 0020): the title bar's, or in a
//! split each pane's own (ADR 0030). The row keeps as many as fit, always with its shown one
//! among them, and a "+N" chip after them opens a panel below the row with every tab. The panel
//! lies over the Session rather than making the row taller: the terminal keeps its size, and the
//! bar its drag area and window buttons.
//!
//! Tabs that don't fit are still laid out, hidden and clipped, so every tab is measured on
//! every frame. A frame drawn from older measurements (a tab was added, a label changed) asks
//! for one more frame with the new ones.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Bounds, Pixels, Point, canvas};

use super::sessions::{Side, Tab};
use super::*;

/// Between two tabs.
const TAB_GAP: f32 = 2.;
/// Between the strip's parts: the tabs, the chip, the + and the room left to drag the window by.
const STRIP_GAP: f32 = 7.;
const CHIP_WIDTH: f32 = 34.;
const ADD_WIDTH: f32 = 26.;
/// The least of the bar that stays empty after the +, to drag the window by.
const DRAG_ROOM: f32 = 8.;
/// What a compact tab saves, for a tab only measured labelled so far, and the other way round.
const LABEL_ESTIMATE: f32 = 60.;
/// A tab never measured, before its first frame.
const UNMEASURED: f32 = 110.;

/// Where a row of tabs is: the title bar's, over the one Session shown, or a pane's own in a
/// split.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum StripAt {
    Title,
    Pane(Side),
}

impl StripAt {
    fn index(self) -> usize {
        match self {
            StripAt::Title => 0,
            StripAt::Pane(Side::Left) => 1,
            StripAt::Pane(Side::Right) => 2,
        }
    }
}

/// Where a tab is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TabPlace {
    /// In a row of tabs; `hidden` when it doesn't fit and is only laid out, to be measured.
    Strip { hidden: bool },
    /// In the panel of every tab, the `n`th.
    Panel(usize),
}

/// The tabs in view, whether they show only their icons, and whether the + has room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub compact: bool,
    pub start: usize,
    pub end: usize,
    pub add: bool,
}

#[derive(Default)]
pub(super) struct TabStrip {
    /// The title bar's row, then the left and right pane's (see `StripAt::index`).
    rows: [Row; 3],
    /// Where the title bar's part over the terminal area starts in the window, as last drawn:
    /// a split's rows there are placed over their panes from it.
    pub(super) title_x: Rc<Cell<Option<f32>>>,
    /// The panel of every tab, open for this item, from this row.
    panel: Option<(ItemKey, StripAt)>,
    panel_focus: Option<FocusHandle>,
    /// The panel's tabs', for the arrow keys to go from tab to tab rather than through each ×.
    panel_tabs: RefCell<Vec<FocusHandle>>,
    /// The panel was open when the chip was pressed: the click only closes it.
    open_at_press: bool,
}

/// One row of tabs, as last drawn.
#[derive(Default)]
struct Row {
    measured: Rc<RefCell<Measured>>,
    /// The first tab in view: the row stays put until its shown tab leaves it.
    start: Cell<usize>,
}

#[derive(Default)]
struct Measured {
    /// Each tab's width as last drawn, labelled and compact.
    full: HashMap<Tab, f32>,
    compact: HashMap<Tab, f32>,
    /// The width for the tabs, the chip and the + together, and where it starts.
    room: f32,
    origin: Point<Pixels>,
    /// How tall the row is, for what opens below it.
    height: f32,
    /// What the last frame was drawn from. When the measurements say otherwise, it is drawn again.
    drawn: Option<(Layout, Vec<f32>)>,
}

impl Measured {
    fn width(&self, tab: &Tab, compact: bool) -> f32 {
        let (own, other) = if compact { (&self.compact, &self.full) } else { (&self.full, &self.compact) };
        own.get(tab).copied().unwrap_or_else(|| match other.get(tab) {
            Some(w) if compact => (w - LABEL_ESTIMATE).max(36.),
            Some(w) => w + LABEL_ESTIMATE,
            None => UNMEASURED,
        })
    }

    fn widths(&self, tabs: &[Tab], compact: bool) -> Vec<f32> {
        tabs.iter().map(|tab| self.width(tab, compact)).collect()
    }

    fn layout(&self, tabs: &[Tab], narrow: bool, active: Option<usize>, start: usize, add: bool) -> Layout {
        // Before the first frame there is nothing to go by: everything, until it is measured.
        if self.room <= 0. {
            return Layout { compact: narrow, start: 0, end: tabs.len(), add };
        }
        let room = |add: bool| self.room - if add { STRIP_GAP + ADD_WIDTH } else { 0. } - STRIP_GAP - DRAG_ROOM;
        let compact = narrow || span(&self.widths(tabs, false)) > room(add);
        let widths = self.widths(tabs, compact);
        let (start, end) = fit(&widths, room(add), active, start);
        // Too narrow for even the shown tab, the chip and the + together: the + goes rather than
        // the bar's parts drawing over each other. Another tab is still Ctrl+Shift+T.
        if add && end - start < tabs.len() && span(&widths[start..end]) + STRIP_GAP + CHIP_WIDTH > room(true) {
            let (start, end) = fit(&widths, room(false), active, start);
            return Layout { compact, start, end, add: false };
        }
        Layout { compact, start, end, add }
    }
}

/// The width of tabs side by side.
fn span(widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>() + TAB_GAP * widths.len().saturating_sub(1) as f32
}

/// The tabs in view, `start..end`, for tabs `widths` wide in `room`. All of them when they fit;
/// otherwise as many as fit beside the chip, from `start` on, moved just enough to show the
/// `active` tab, and never leaving room unused after the last. One at least, even if it doesn't
/// fit.
fn fit(widths: &[f32], room: f32, active: Option<usize>, start: usize) -> (usize, usize) {
    let n = widths.len();
    if span(widths) <= room || n == 0 {
        return (0, n);
    }
    let room = room - STRIP_GAP - CHIP_WIDTH;
    let fits = |start: usize, end: usize| end - start <= 1 || span(&widths[start..end]) <= room;
    let mut start = start.min(n - 1);
    if let Some(active) = active.filter(|&a| a < n) {
        start = start.min(active);
        // Past the end: the shown tab becomes the last in view.
        if !fits(start, active + 1) {
            start = active;
            while start > 0 && fits(start - 1, active + 1) {
                start -= 1;
            }
        }
    }
    let mut end = start + 1;
    while end < n && fits(start, end + 1) {
        end += 1;
    }
    // At the end with room to spare: take in tabs before.
    while end == n && start > 0 && fits(start - 1, end) {
        start -= 1;
    }
    (start, end)
}

impl TabStrip {
    fn row(&self, at: StripAt) -> &Row {
        &self.rows[at.index()]
    }

    pub(super) fn panel_open_for(&self, item: &ItemKey, at: StripAt) -> bool {
        self.panel.as_ref().is_some_and(|(open, open_at)| open == item && *open_at == at)
    }

    /// Where a row's tabs start, and the bottom of the row: what opens from it opens there.
    pub(super) fn below(&self, at: StripAt) -> Point<Pixels> {
        let measured = self.row(at).measured.borrow();
        gpui::point(measured.origin.x, measured.origin.y + px(measured.height))
    }

    pub(super) fn panel_tab_focus(&self, n: usize) -> Option<FocusHandle> {
        self.panel_tabs.borrow().get(n).cloned()
    }

    /// Focus handles for `count` tabs in the panel.
    fn ensure_panel_tabs(&self, count: usize, cx: &mut App) {
        let mut tabs = self.panel_tabs.borrow_mut();
        while tabs.len() < count {
            tabs.push(cx.focus_handle());
        }
    }

    /// The panel's tab `step` from the focused one, round the ends.
    fn step_panel_focus(&self, count: usize, step: isize, window: &mut Window, cx: &mut App) {
        let tabs = self.panel_tabs.borrow();
        let count = count.min(tabs.len());
        if count == 0 {
            return;
        }
        let next = match tabs[..count].iter().position(|f| f.is_focused(window)) {
            Some(i) => (i as isize + step).rem_euclid(count as isize) as usize,
            None => 0,
        };
        window.focus(&tabs[next], cx);
    }
}

impl Workspace {
    /// The shown item's tabs as many as fit, the chip for the rest, then the + (`add`). The rest
    /// of the width stays empty, to drag the window by.
    /// `shown` is the row's shown Session: the main window's, or its pane's in a split.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_tab_row(
        &self,
        at: StripAt,
        item: &ItemKey,
        tabs: &[Tab],
        shown: Option<usize>,
        narrow: bool,
        add: Option<AnyElement>,
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strip = self.w.tab_strip.row(at);
        let active_ix = tabs.iter().position(|tab| tab.session().is_some() && tab.session() == shown);
        let has_add = add.is_some();
        let measured = strip.measured.borrow();
        let layout = measured.layout(tabs, narrow, active_ix, strip.start.get(), has_add);
        strip.start.set(layout.start);
        let widths = measured.widths(tabs, layout.compact);
        drop(measured);
        let overflow = layout.end - layout.start < tabs.len();
        let shift = span(&widths[..layout.start]) + if layout.start > 0 { TAB_GAP } else { 0. };
        let extent = span(&widths[layout.start..layout.end]);

        let elements: Vec<AnyElement> = tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let hidden = i < layout.start || i >= layout.end;
                self.render_tab(at, item, *tab, layout.compact, TabPlace::Strip { hidden }, p, cx)
            })
            .collect();

        // Each tab's width, for the next frame.
        let record = {
            let measured = strip.measured.clone();
            let tabs = tabs.to_vec();
            let compact = layout.compact;
            move |bounds: Vec<Bounds<Pixels>>, _: &mut Window, _: &mut App| {
                let mut measured = measured.borrow_mut();
                measured.full.retain(|tab, _| tabs.contains(tab));
                measured.compact.retain(|tab, _| tabs.contains(tab));
                let into = if compact { &mut measured.compact } else { &mut measured.full };
                for (tab, bounds) in tabs.iter().zip(bounds) {
                    into.insert(*tab, f32::from(bounds.size.width));
                }
            }
        };
        // The room, and whether this frame was drawn from what is now measured.
        let check = {
            let measured = strip.measured.clone();
            let tabs = tabs.to_vec();
            let start = layout.start;
            let view = cx.entity_id();
            move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                let mut measured = measured.borrow_mut();
                measured.room = f32::from(bounds.size.width);
                measured.origin = bounds.origin;
                measured.height = f32::from(bounds.size.height);
                let now = measured.layout(&tabs, narrow, active_ix, start, has_add);
                let now = (now, measured.widths(&tabs, now.compact));
                let stale = measured.drawn.as_ref().is_none_or(|(layout, widths)| {
                    *layout != now.0 || widths.len() != now.1.len() || widths.iter().zip(&now.1).any(|(a, b)| (a - b).abs() > 0.5)
                });
                if stale {
                    measured.drawn = Some(now);
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
            }
        };
        // What this frame is drawn from, for `check` to compare with.
        strip.measured.borrow_mut().drawn = Some((layout, widths));

        let hidden_count = tabs.len() - (layout.end - layout.start);
        let chip = overflow.then(|| {
            // The most pressing state among the tabs out of view, so a dropped Session can't hide.
            let mark = tabs
                .iter()
                .enumerate()
                .filter(|(i, _)| *i < layout.start || *i >= layout.end)
                .filter_map(|(_, tab)| tab.session().and_then(|id| self.sessions.get(id)).and_then(|s| self.tab_mark(s, p)))
                .max_by_key(|(_, rank)| *rank)
                .map(|(color, _)| color);
            self.render_tab_chip(at, item, hidden_count, mark, p, cx)
        });

        div()
            .id("session-tab-row")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            // Narrower still than one tab and the chip: cut off, not drawn under the state.
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(STRIP_GAP))
            .child(
                div()
                    .id("session-tabs")
                    .role(gpui::Role::TabList)
                    .aria_label("Sessions")
                    // Cut off rather than drawn under the state, on the frame before they are
                    // measured.
                    .min_w_0()
                    .when(overflow, |el| el.flex_shrink_0().w(px(extent)))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(TAB_GAP))
                            .when(overflow, |el| el.ml(px(-shift)))
                            .on_children_prepainted(record)
                            .children(elements),
                    ),
            )
            .children(chip)
            .children(add.filter(|_| layout.add).map(|add| div().flex_shrink_0().child(add)))
            // Last, so the tabs are measured by the time it looks.
            .child(canvas(check, |_, _, _, _| {}).absolute().size_full())
            .into_any_element()
    }

    /// "+N": how many tabs are out of view, a dot for the most pressing state among them, and a
    /// click shows them all.
    fn render_tab_chip(
        &self, at: StripAt, item: &ItemKey, count: usize, mark: Option<Hsla>, p: AppPalette, cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.w.tab_strip.panel_open_for(item, at);
        let label: SharedString = format!("{count} more {}", if count == 1 { "tab" } else { "tabs" }).into();
        let item = item.clone();
        div()
            .id("session-tabs-more")
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open)
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
            .relative()
            .flex_shrink_0()
            .w(px(CHIP_WIDTH))
            .h(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(p.corner(7.))
            .cursor_pointer()
            .text_size(px(12.))
            .font_weight(crate::theme::MEDIUM)
            .text_color(p.text_muted)
            .map(|el| if open { el.bg(p.active).text_color(p.active_text) } else { el.hover(|s| s.bg(p.hover).text_color(p.text)) })
            .when(!open, |el| el.tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)))
            // See `strip_action`: a button in the title bar's drag area.
            .occlude()
            .capture_any_mouse_down(cx.listener_in(|this, _: &gpui::MouseDownEvent, _, _| {
                this.w.tab_strip.open_at_press = this.w.tab_strip.panel.is_some();
            }))
            .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                this.focus_strip(at, window, cx);
                if std::mem::take(&mut this.w.tab_strip.open_at_press) || this.w.tab_strip.panel.is_some() {
                    this.close_tab_panel(window, cx);
                } else {
                    this.open_tab_panel(item.clone(), at, window, cx);
                }
            }))
            .child(format!("+{count}"))
            .when_some(mark, |el, color| {
                el.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .right(px(2.))
                        .size(px(7.))
                        .rounded_full()
                        .border_1()
                        .border_color(if open { p.active } else { p.canvas })
                        .bg(if open { crate::theme::legible(color, p.active, 3.) } else { color }),
                )
            })
            .into_any_element()
    }

    fn open_tab_panel(&mut self, item: ItemKey, at: StripAt, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        self.w.tab_strip.panel_focus.get_or_insert_with(|| cx.focus_handle());
        // The keyboard starts on the shown tab; the arrow keys go through the others from there,
        // and Escape closes it.
        let tabs = self.item_tabs(&item);
        self.w.tab_strip.ensure_panel_tabs(tabs.len(), cx);
        let row_shown = self.strip_session(at);
        let shown = tabs.iter().position(|tab| tab.session().is_some() && tab.session() == row_shown).unwrap_or(0);
        if let Some(focus) = self.w.tab_strip.panel_tab_focus(shown) {
            window.focus(&focus, cx);
        }
        self.w.tab_strip.panel = Some((item, at));
        cx.notify();
    }

    /// Close the panel of every tab, giving the keyboard back to the Session if it was there.
    pub(super) fn close_tab_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.w.tab_strip.panel.take().is_none() {
            return;
        }
        if self.w.tab_strip.panel_focus.as_ref().is_some_and(|f| f.contains_focused(window, cx)) {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    /// The panel closes when its row no longer shows its item, a dialog opens, or every tab fits.
    pub(super) fn close_stale_tab_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((item, at)) = &self.w.tab_strip.panel else { return };
        let shown = self.w.page == Page::Sessions
            && self.strip_session(*at).and_then(|id| self.sessions.get(id)).is_some_and(|entry| entry.item() == item);
        let overflow = self
            .w
            .tab_strip
            .row(*at)
            .measured
            .borrow()
            .drawn
            .as_ref()
            .is_some_and(|(layout, widths)| layout.end - layout.start < widths.len());
        if !shown || !overflow || self.modal_open(cx) {
            self.close_tab_panel(window, cx);
        }
    }

    /// The panel of every tab: below its row, as wide as the tabs' room, the tabs wrapping in
    /// their order. They act as in the row; choosing one closes the panel, closing one keeps it
    /// open.
    pub(super) fn render_tab_panel(&self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (item, at) = self.w.tab_strip.panel.clone()?;
        let focus = self.w.tab_strip.panel_focus.clone()?;
        let room = self.w.tab_strip.row(at).measured.borrow().room;
        let below = self.w.tab_strip.below(at);
        let window_width = f32::from(window.bounds().size.width);
        let width = room.max(260.).min(window_width - ISLAND_GAP * 2.);
        // Labelled: there is room for them here.
        let tabs = self.item_tabs(&item);
        let count = tabs.len();
        self.w.tab_strip.ensure_panel_tabs(count, cx);
        let tabs: Vec<AnyElement> =
            tabs.into_iter().enumerate().map(|(n, tab)| self.render_tab(at, &item, tab, false, TabPlace::Panel(n), p, cx)).collect();
        let reduce_motion = cx.reduce_motion();
        let panel = div()
            .id("session-tabs-panel")
            .role(gpui::Role::TabList)
            .aria_label("All sessions")
            .track_focus(&focus)
            .tab_group()
            .occlude()
            .w(px(width))
            .p(px(6.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .rounded(p.corner(10.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .shadow_lg()
            .on_mouse_down_out(cx.listener_in(|this, _: &gpui::MouseDownEvent, window, cx| this.close_tab_panel(window, cx)))
            .on_key_down(cx.listener_in(move |this, event: &gpui::KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" => {
                    this.close_tab_panel(window, cx);
                    cx.stop_propagation();
                }
                "right" | "down" => {
                    this.w.tab_strip.step_panel_focus(count, 1, window, cx);
                    cx.stop_propagation();
                }
                "left" | "up" => {
                    this.w.tab_strip.step_panel_focus(count, -1, window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }))
            .children(tabs);
        let panel = if reduce_motion {
            panel.into_any_element()
        } else {
            panel
                .with_animation(
                    "session-tabs-panel-in",
                    Animation::new(Duration::from_millis(120)).with_easing(gpui::ease_out_quint()),
                    |el, t| el.opacity(t).mt(px(-4. * (1. - t))),
                )
                .into_any_element()
        };
        Some(
            deferred(
                anchored()
                    .position(gpui::point(below.x - px(6.), below.y))
                    .snap_to_window_with_margin(px(ISLAND_GAP))
                    .child(panel),
            )
            .with_priority(5)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM_FOR: fn(usize) -> f32 = |n| n as f32 * 100. + (n - 1) as f32 * TAB_GAP + STRIP_GAP + CHIP_WIDTH;

    #[test]
    fn all_fit() {
        assert_eq!(fit(&[100.; 4], 500., Some(3), 0), (0, 4));
        assert_eq!(fit(&[], 0., None, 0), (0, 0));
    }

    #[test]
    fn as_many_as_fit_beside_the_chip() {
        assert_eq!(fit(&[100.; 10], ROOM_FOR(3), Some(0), 0), (0, 3));
        // Not quite room for a third.
        assert_eq!(fit(&[100.; 10], ROOM_FOR(3) - 1., Some(0), 0), (0, 2));
    }

    #[test]
    fn the_shown_tab_stays_in_view() {
        // Past the end: it becomes the last in view.
        assert_eq!(fit(&[100.; 10], ROOM_FOR(3), Some(6), 0), (4, 7));
        // Before the start: it becomes the first.
        assert_eq!(fit(&[100.; 10], ROOM_FOR(3), Some(2), 4), (2, 5));
        // In view: the strip stays put.
        assert_eq!(fit(&[100.; 10], ROOM_FOR(3), Some(5), 4), (4, 7));
    }

    #[test]
    fn no_room_left_unused_at_the_end() {
        // The tabs after the start were closed: those before come back into view.
        assert_eq!(fit(&[100.; 5], ROOM_FOR(3), Some(4), 4), (2, 5));
    }

    #[test]
    fn one_at_least() {
        assert_eq!(fit(&[500.; 3], ROOM_FOR(1), Some(1), 0), (1, 2));
    }

    #[test]
    fn labels_go_before_tabs_do() {
        let tabs = [Tab::Main { protocol: Protocol::Ssh, session: Some(1) }, Tab::Extra { protocol: Protocol::Ssh, session: 2 }];
        let mut measured = Measured { room: 300., ..Default::default() };
        measured.full.extend(tabs.iter().map(|t| (*t, 130.)));
        measured.compact.extend(tabs.iter().map(|t| (*t, 50.)));
        // 2 × 130 + 2 = 262 doesn't fit in 300 − 33 (+) − 15 (drag room) = 252: compact, both in view.
        assert_eq!(measured.layout(&tabs, false, Some(1), 0, true), Layout { compact: true, start: 0, end: 2, add: true });
        // Room enough: the labels come back.
        measured.room = 400.;
        assert_eq!(measured.layout(&tabs, false, Some(1), 0, true), Layout { compact: false, start: 0, end: 2, add: true });
        // A narrow window is compact anyway.
        assert!(measured.layout(&tabs, true, Some(1), 0, true).compact);
    }

    #[test]
    fn the_add_button_goes_before_the_shown_tab_does() {
        let tabs = [
            Tab::Main { protocol: Protocol::Ssh, session: Some(1) },
            Tab::Extra { protocol: Protocol::Ssh, session: 2 },
            Tab::Extra { protocol: Protocol::Ssh, session: 3 },
        ];
        let mut measured = Measured { room: 120., ..Default::default() };
        measured.compact.extend(tabs.iter().map(|t| (*t, 50.)));
        // 50 + 7 + 34 (chip) = 91 doesn't fit in 120 − 33 (+) − 15 = 72, but does in 105.
        assert_eq!(measured.layout(&tabs, true, Some(1), 0, true), Layout { compact: true, start: 1, end: 2, add: false });
        // Room for the shown tab, the chip and the +: it stays.
        measured.room = 160.;
        assert_eq!(measured.layout(&tabs, true, Some(1), 0, true), Layout { compact: true, start: 1, end: 2, add: true });
    }
}
