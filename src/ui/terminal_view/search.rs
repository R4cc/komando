//! The search bar over a terminal's output (Ctrl+Shift+F): Scrollback search, highlighting
//! every match on screen and stepping through them. The searching itself is in `crate::search`.
//!
//! The bar floats over the top-right corner of the output rather than taking a row of its own,
//! so opening it never resizes the terminal (which the remote shell would have to redraw for).

use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions as _, Scroll};
use alacritty_terminal::index::{Line, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Entity, Focusable as _, KeyDownEvent, MouseButton, MouseDownEvent, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;

use super::grid::view_offset;
use super::{SEARCH_CONTEXT, SearchNewer, SearchOlder, TerminalView};
use crate::search::{self, Matches, Query, Refreshed, Snapshot};
use crate::theme::{AppPalette, Appearance};
use crate::ui::minimap::SearchMarks;
use crate::ui::widgets::{icon_el, thousands};

/// Shortest wait between copying new output for an open search. A refresh that took longer
/// waits four times as long, so a huge Scrollback receiving output isn't copied over and over.
const REFRESH_MIN: Duration = Duration::from_millis(250);

/// The bar's distance from the output's top, its height, and where it ends.
const BAR_TOP: f32 = 6.;
const BAR_HEIGHT: f32 = 36.;
pub(super) const BAR_BOTTOM: f32 = BAR_TOP + BAR_HEIGHT;

/// The open search bar and what it found.
pub(super) struct SearchBar {
    input: Entity<InputState>,
    case_sensitive: bool,
    regex: bool,
    /// Why the pattern can't be used (a regular expression that doesn't parse).
    error: Option<String>,
    /// The text searched (see `crate::search::Snapshot`).
    snapshot: Option<Arc<Snapshot>>,
    matches: Arc<Matches>,
    /// The query `matches` were found for: as output arrives, only the new rows are searched
    /// for it again.
    searched: Option<Query>,
    /// Index into `matches.ranges` of the match stepped to.
    current: Option<usize>,
    /// Output that arrived (or grid changes), counted; and the count the copy includes. They
    /// differ while there is output the copy doesn't have.
    seen: u64,
    copied: u64,
    /// The field is empty: nothing to search, nor to refresh for.
    empty: bool,
    /// A search is running off the UI thread; results from older ones are dropped.
    running: bool,
    generation: u64,
    /// A refresh is waiting for `refresh_wait` to pass.
    refresh_pending: bool,
    refresh_wait: Duration,
    /// Cached `Snapshot::shift` for the current snapshot while no scrollback change occurred.
    shift_cache: ShiftCache,
    _subscription: Subscription,
}

/// Cached `Snapshot::shift` result, reused across frames while the grid's scrollback hasn't
/// moved (no Wakeup arrived, proxy is not dirty, history/size/screen mode match, and a sample of
/// the rows is still where it was).
#[derive(Default)]
struct ShiftCache {
    cached: Cell<Option<(ShiftKey, Option<usize>)>>,
    /// Most recent known shift for the current snapshot, used as a hint for `shift_near` when
    /// new output arrives between full background refreshes.
    last_moved: Cell<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShiftKey {
    seen: u64,
    history: usize,
    hidden: usize,
    columns: usize,
    alt_screen: bool,
}

impl ShiftCache {
    fn clear(&self) {
        self.cached.set(None);
        self.last_moved.set(0);
    }

    fn shift<T>(
        &self,
        snapshot: &Snapshot,
        term: &alacritty_terminal::Term<T>,
        max_history: usize,
        seen: u64,
        dirty: bool,
    ) -> Option<usize> {
        let grid = term.grid();
        let key = ShiftKey {
            seen,
            history: grid.history_size(),
            hidden: grid.hidden_history(),
            columns: grid.columns(),
            alt_screen: term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN),
        };
        if !dirty
            && let Some((cached_key, cached_moved)) = self.cached.get()
            && cached_key == key
            // The parser lets go of the terminal between the pieces of a batch and tells the UI only
            // at its end, so rows of a full Scrollback may have moved without a sign of it.
            && cached_moved.is_none_or(|moved| snapshot.is_shifted_by(term, moved))
        {
            return cached_moved;
        }
        let moved = snapshot.shift_near(term, max_history, self.last_moved.get());
        if let Some(m) = moved {
            self.last_moved.set(m);
        }
        if !dirty {
            self.cached.set(Some((key, moved)));
        }
        moved
    }
}

impl SearchBar {
    fn stale(&self) -> bool {
        self.seen != self.copied
    }

    fn query(&self, cx: &gpui::App) -> Query {
        Query {
            text: self.input.read(cx).value().to_string(),
            case_sensitive: self.case_sensitive,
            regex: self.regex,
        }
    }

    /// The current match's start as (row, byte in the row) of the copy.
    fn current_position(&self) -> Option<(usize, usize)> {
        let snapshot = self.snapshot.as_ref()?;
        let range = self.matches.ranges.get(self.current?)?;
        Some(snapshot.position(range.start))
    }
}

/// Why a search runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// The query changed: show the match nearest to where you were, scrolling to it.
    Query,
    /// New output: keep the match you are on, and leave the view where it is.
    Refresh,
}

/// Search bars opened so far: each counts its searches from its own start.
static BARS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// One highlighted match on screen: view row, columns, and whether it's the current one.
pub(super) type Highlight = (i32, Range<usize>, bool);

impl TerminalView {
    /// Open the search bar, or give it the keyboard again with its text selected.
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt.is_some() || self.route.is_some() {
            return;
        }
        let input = match &self.search {
            Some(bar) => bar.input.clone(),
            None => {
                // The last search comes back, as in other terminals and editors.
                let last = self.last_search.clone();
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Find in output").default_value(last.text.clone()));
                let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => this.start_search(Reason::Query, cx),
                    // Enter goes up the Scrollback, to older output; Shift+Enter comes back down.
                    InputEvent::PressEnter { shift, .. } => this.step_search(!*shift, cx),
                    _ => {}
                });
                self.search = Some(SearchBar {
                    input: input.clone(),
                    case_sensitive: last.case_sensitive,
                    regex: last.regex,
                    error: None,
                    snapshot: None,
                    matches: Arc::default(),
                    searched: None,
                    current: None,
                    seen: 1,
                    copied: 0,
                    empty: last.text.is_empty(),
                    running: false,
                    // Apart from any earlier bar's: a search still running for a closed bar
                    // mustn't be taken for this one's.
                    generation: BARS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 32,
                    refresh_pending: false,
                    refresh_wait: REFRESH_MIN,
                    shift_cache: ShiftCache::default(),
                    _subscription: subscription,
                });
                if !last.text.is_empty() {
                    self.start_search(Reason::Query, cx);
                }
                input
            }
        };
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        cx.notify();
    }

    /// Close the bar and give the keyboard back to the terminal. The match you were on stays
    /// selected, ready to copy.
    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.search.take() else { return };
        self.last_search = bar.query(cx);
        if let (Some(snapshot), Some(range)) = (&bar.snapshot, bar.current.and_then(|i| bar.matches.ranges.get(i))) {
            let mut term = self.term.lock();
            if let Some(moved) = bar.shift_cache.shift(snapshot, &term, self.scrollback, bar.seen, self.proxy.is_dirty())
                && let Some((start, end)) = search::grid_span(&term, snapshot, range.clone(), moved)
            {
                let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
                selection.update(end, Side::Right);
                term.selection = Some(selection);
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Whether the search bar's field has the keyboard.
    pub(super) fn search_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.search.as_ref().is_some_and(|bar| bar.input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Paste into the search field (Ctrl+Shift+V there), its first line with text only.
    pub(super) fn paste_into_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = &self.search else { return };
        let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().to_string();
        bar.input.update(cx, |state, cx| state.insert(line, window, cx));
    }

    fn toggle_search_option(&mut self, regex: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.search.as_mut() else { return };
        if regex {
            bar.regex = !bar.regex;
        } else {
            bar.case_sensitive = !bar.case_sensitive;
        }
        let input = bar.input.clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        self.start_search(Reason::Query, cx);
    }

    /// Output arrived or the grid changed: search the new text once `refresh_wait` has passed.
    pub(super) fn search_output(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = self.search.as_mut() else { return };
        bar.seen += 1;
        if bar.refresh_pending || bar.running || bar.empty {
            return;
        }
        bar.refresh_pending = true;
        let wait = bar.refresh_wait;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                let Some(bar) = this.search.as_mut() else { return };
                bar.refresh_pending = false;
                if bar.stale() && !bar.running {
                    this.start_search(Reason::Refresh, cx);
                }
            });
        })
        .detach();
    }

    /// Search off the UI thread: bring the copy up to date if output arrived, then run the
    /// pattern over it. A newer search replaces one still running.
    fn start_search(&mut self, reason: Reason, cx: &mut Context<Self>) {
        let Some(bar) = self.search.as_mut() else { return };
        let query = bar.query(cx);
        bar.empty = query.text.is_empty();
        let regex = match query.compile() {
            Ok(Some(regex)) => regex,
            result => {
                bar.error = result.err();
                bar.matches = Arc::default();
                bar.searched = None;
                bar.current = None;
                bar.generation += 1;
                bar.running = false;
                cx.notify();
                return;
            }
        };
        bar.error = None;
        bar.generation += 1;
        bar.running = true;
        let generation = bar.generation;
        let anchor = bar.current_position();
        let old = bar.snapshot.clone();
        // The matches in `old`, when they were found for this query.
        let prior = (bar.searched.as_ref() == Some(&query)).then(|| bar.matches.clone());
        // A search that replaces one still copying copies again: that copy is thrown away.
        let copy = bar.stale() || old.is_none();
        let seen = bar.seen;
        let term = self.term.clone();
        let max_history = self.scrollback;
        let started = Instant::now();
        let work = cx.background_spawn(async move {
            let old = old.unwrap_or_default();
            let (snapshot, refreshed) = if copy {
                // Only the copying holds the terminal; building and searching don't.
                let fresh = crate::perf::time("search copy", || old.refresh(&*term.lock(), max_history));
                let (snapshot, refreshed) = old.assemble(fresh);
                (Arc::new(snapshot), refreshed)
            } else {
                (old.clone(), Refreshed::Moved(0))
            };
            let matches = crate::perf::time("search match", || match prior {
                Some(prior) => prior.refind(&old, &snapshot, refreshed, &regex),
                None => Matches::find(&snapshot, &regex),
            });
            (snapshot, refreshed, matches)
        });
        cx.spawn(async move |this, cx| {
            let (snapshot, refreshed, matches) = work.await;
            let _ = this.update(cx, |this, cx| {
                let copied = copy.then_some(seen);
                let found = (snapshot, refreshed, matches, query);
                this.search_done(generation, reason, anchor, copied, found, started.elapsed(), cx);
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn search_done(
        &mut self,
        generation: u64,
        reason: Reason,
        anchor: Option<(usize, usize)>,
        copied: Option<u64>,
        (snapshot, refreshed, matches, query): (Arc<Snapshot>, Refreshed, Matches, Query),
        took: Duration,
        cx: &mut Context<Self>,
    ) {
        if !self.search.as_ref().is_some_and(|bar| bar.generation == generation) {
            return;
        }
        let Some(bar) = self.search.as_mut() else { return };
        bar.running = false;
        bar.refresh_wait = (took * 4).max(REFRESH_MIN);
        bar.snapshot = Some(snapshot.clone());
        bar.shift_cache.clear();
        bar.matches = Arc::new(matches);
        bar.searched = Some(query);
        if let Some(copied) = copied {
            bar.copied = copied;
        }
        // Where the match you were on is in the new copy, if its rows are still there.
        let anchor = match (anchor, refreshed) {
            (Some((row, byte)), Refreshed::Moved(moved)) if row >= moved => Some(snapshot.offset(row - moved, byte)),
            _ => None,
        };
        let anchor = anchor.or_else(|| self.view_bottom(&snapshot));
        let Some(bar) = self.search.as_mut() else { return };
        bar.current = anchor.and_then(|at| bar.matches.at_or_before(at));
        let stale = bar.stale();
        if reason == Reason::Query {
            self.reveal_search_match();
        }
        if stale {
            self.search_output(cx);
        }
        cx.notify();
    }

    /// The end of the bottom row on screen, as a byte of the copy: searching starts there.
    fn view_bottom(&self, snapshot: &Snapshot) -> Option<usize> {
        if snapshot.is_empty() {
            return None;
        }
        let term = self.term.lock();
        let moved = match &self.search {
            Some(bar) => bar.shift_cache.shift(snapshot, &term, self.scrollback, bar.seen, self.proxy.is_dirty())?,
            None => snapshot.shift(&term, self.scrollback)?,
        };
        let grid = term.grid();
        let bottom = grid.screen_lines() as i64 - 1 - view_offset(&*term) as i64;
        let row = (bottom + grid.history_size() as i64 + moved as i64).max(0) as usize;
        Some(snapshot.offset(row, usize::MAX))
    }

    /// Step to the next match up (`older`) or down the Scrollback, wrapping at the ends.
    fn step_search(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(bar) = self.search.as_ref() else { return };
        let count = bar.matches.ranges.len();
        if count == 0 {
            return;
        }
        let current = match bar.current {
            Some(i) if older => (i + count - 1) % count,
            Some(i) => (i + 1) % count,
            None => {
                let snapshot = bar.snapshot.clone();
                let matches = bar.matches.clone();
                let at = snapshot.and_then(|s| self.view_bottom(&s));
                at.and_then(|at| matches.at_or_before(at)).unwrap_or(count - 1)
            }
        };
        if let Some(bar) = self.search.as_mut() {
            bar.current = Some(current);
        }
        self.reveal_search_match();
        cx.notify();
    }

    /// Scroll the current match into view, about halfway down, unless it's already on screen.
    fn reveal_search_match(&mut self) {
        let Some(bar) = &self.search else { return };
        let (Some(snapshot), Some(range)) = (&bar.snapshot, bar.current.and_then(|i| bar.matches.ranges.get(i))) else {
            return;
        };
        let mut term = self.term.lock();
        let Some(moved) = bar.shift_cache.shift(snapshot, &term, self.scrollback, bar.seen, self.proxy.is_dirty()) else {
            return;
        };
        let Some((start, end)) = search::grid_span(&term, snapshot, range.clone(), moved) else { return };
        let grid = term.grid();
        let rows = grid.screen_lines() as i32;
        let offset = view_offset(&*term) as i32;
        if start.line.0 + offset >= 0 && end.line.0 + offset < rows {
            return;
        }
        let target = (rows / 2 - start.line.0).clamp(0, grid.history_size() as i32);
        // Scrolling moves the terminal's own offset, which can be past the painted one.
        let raw = grid.display_offset() as i32;
        term.scroll_display(Scroll::Delta(target - raw));
    }

    /// The matches on screen, for the grid to paint under their text, and all of them for the
    /// minimap to mark. A row whose text is no longer what was searched (output moved it, or a
    /// program redrew it) shows none until the next refresh catches up.
    pub(super) fn search_view(&self) -> (Vec<Highlight>, Option<SearchMarks>) {
        let Some(bar) = &self.search else { return (Vec::new(), None) };
        let Some(snapshot) = &bar.snapshot else { return (Vec::new(), None) };
        if bar.matches.ranges.is_empty() || snapshot.is_empty() {
            return (Vec::new(), None);
        }
        let term = self.term.lock();
        let Some(moved) = bar.shift_cache.shift(snapshot, &term, self.scrollback, bar.seen, self.proxy.is_dirty()) else {
            return (Vec::new(), None);
        };
        let marks = SearchMarks { snapshot: snapshot.clone(), matches: bar.matches.clone(), moved, current: bar.current };
        (Self::on_screen(&term, bar, snapshot, moved), Some(marks))
    }

    fn on_screen<T>(
        term: &alacritty_terminal::Term<T>,
        bar: &SearchBar,
        snapshot: &Snapshot,
        moved: usize,
    ) -> Vec<Highlight> {
        let grid = term.grid();
        let rows = grid.screen_lines();
        let offset = view_offset(term) as i64;
        // The copy's row shown at the top of the view.
        let first = grid.history_size() as i64 + moved as i64 - offset;
        if first < 0 || first as usize >= snapshot.row_count() {
            return Vec::new();
        }
        let first = first as usize;
        let last = (first + rows - 1).min(snapshot.row_count() - 1);
        let (from, to) = (snapshot.offset(first, 0), snapshot.offset(last, usize::MAX));
        let line_of = |row: usize| Line(row as i32 - moved as i32 - grid.history_size() as i32);
        let mut same: Vec<Option<bool>> = vec![None; last - first + 1];
        let mut out = Vec::new();
        let start = bar.matches.ranges.partition_point(|m| m.end <= from);
        for (i, range) in bar.matches.ranges.iter().enumerate().skip(start) {
            if range.start > to {
                break;
            }
            let current = bar.current == Some(i);
            for (row, bytes) in snapshot.spans_from(bar.matches.starts[i], range.clone()) {
                if row < first || row > last {
                    continue;
                }
                let line = line_of(row);
                let unchanged = *same[row - first]
                    .get_or_insert_with(|| search::row_equals(&grid[line], snapshot.row_text(row)));
                if !unchanged {
                    continue;
                }
                if let Some(cols) = search::columns(&grid[line], bytes) {
                    out.push(((line.0 as i64 + offset) as i32, cols, current));
                }
            }
        }
        out
    }

    /// The bar, over the top-right corner of the output.
    pub(super) fn render_search_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.search.as_ref()?;
        let p = cx.global::<Appearance>().app;
        let has_query = !bar.input.read(cx).value().is_empty();
        let count = bar.matches.ranges.len();
        let (status, status_color) = match (&bar.error, bar.current) {
            (Some(error), _) => (error.clone(), p.danger),
            _ if !has_query => (String::new(), p.text_faint),
            _ if bar.snapshot.is_none() || (bar.running && count == 0) => (String::new(), p.text_faint),
            _ if bar.matches.total == 0 => ("No matches".into(), p.text_muted),
            (None, Some(i)) => (format!("{} of {}", thousands(bar.matches.ordinal(i)), thousands(bar.matches.total)), p.text_muted),
            (None, None) => (format!("{} found", thousands(bar.matches.total)), p.text_muted),
        };
        let can_step = count > 0;
        let (case_tip, regex_tip) = if cfg!(target_os = "macos") {
            ("Match case (Option+C)", "Use regular expression (Option+R)")
        } else {
            ("Match case (Alt+C)", "Use regular expression (Alt+R)")
        };
        // At least as wide as a usual count, right-aligned, so "9 of 17" becoming "10 of 17"
        // doesn't resize the field beside it.
        let status = crate::ui::widgets::tabular(div().id("search-status"))
            .min_w(px(64.))
            .text_right()
            .max_w(px(150.))
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_size(px(12.))
            .text_color(status_color)
            // Most reasons a pattern can't be used are longer than there is room for.
            .when_some(bar.error.clone(), |el, error| el.tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)))
            .child(status);
        let stop = |_: &MouseDownEvent, window: &mut Window, cx: &mut gpui::App| {
            // Clicks on the bar are not clicks on the terminal: no selection, and the keyboard
            // stays where it was.
            window.prevent_default();
            cx.stop_propagation();
        };
        Some(
            div()
                .id("search-bar")
                .key_context(SEARCH_CONTEXT)
                .absolute()
                .top(px(BAR_TOP))
                .right(px(6.))
                .w(px(400.))
                .h(px(BAR_HEIGHT))
                .max_w(gpui::relative(0.92))
                .flex()
                .items_center()
                .gap(px(2.))
                .p(px(4.))
                .rounded(p.corner(10.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .font_family(p.font_family)
                .cursor_default()
                .on_mouse_down(MouseButton::Left, stop)
                .on_mouse_down(MouseButton::Middle, stop)
                .on_mouse_down(MouseButton::Right, stop)
                .on_action(cx.listener(|this, _: &Escape, window, cx| this.close_search(window, cx)))
                .on_action(cx.listener(|this, _: &SearchOlder, _, cx| this.step_search(true, cx)))
                .on_action(cx.listener(|this, _: &SearchNewer, _, cx| this.step_search(false, cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let m = &event.keystroke.modifiers;
                    if m.alt && !m.control && !m.shift {
                        match event.keystroke.key.as_str() {
                            "c" => this.toggle_search_option(false, window, cx),
                            "r" => this.toggle_search_option(true, window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&bar.input)
                            .small()
                            .appearance(false)
                            .prefix(icon_el("search", 13., p.text_faint))
                            .suffix(status),
                    ),
                )
                .child(
                    toggle("search-case", "case-sensitive", case_tip, bar.case_sensitive, p)
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_search_option(false, window, cx))),
                )
                .child(
                    toggle("search-regex", "regex", regex_tip, bar.regex, p)
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_search_option(true, window, cx))),
                )
                .child(div().w(px(1.)).h(px(18.)).mx(px(3.)).bg(p.border))
                .child(
                    tool("search-older", "arrow-up", "Older match (Enter or Up)", can_step, p)
                        .on_click(cx.listener(|this, _, _, cx| this.step_search(true, cx))),
                )
                .child(
                    tool("search-newer", "arrow-down", "Newer match (Shift+Enter or Down)", can_step, p)
                        .on_click(cx.listener(|this, _, _, cx| this.step_search(false, cx))),
                )
                .child(
                    tool("search-close", "x", "Close (Escape)", true, p)
                        .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
                )
                .into_any_element(),
        )
    }
}

/// A small icon button with a tooltip.
fn tool(id: &'static str, icon: &str, tip: &'static str, enabled: bool, p: AppPalette) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(tip)
        .size(px(26.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(p.corner(6.))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .when(enabled, |el| el.cursor_pointer().hover(move |s| s.bg(p.hover)))
        .child(icon_el(icon, 15., if enabled { p.text_muted } else { p.text_faint.opacity(0.5) }))
}

/// An option that is on or off, lit in the brand color while on.
fn toggle(id: &'static str, icon: &str, tip: &'static str, on: bool, p: AppPalette) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::CheckBox)
        .aria_label(tip)
        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
        .size(px(26.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(p.corner(6.))
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .when(on, |el| el.bg(p.brand_soft).border_1().border_color(p.brand))
        .when(!on, |el| el.hover(move |s| s.bg(p.hover)))
        .font_weight(crate::theme::MEDIUM)
        .child(icon_el(icon, 15., if on { p.active_text } else { p.text_muted }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    #[test]
    fn shift_cache_reuses_when_idle_and_invalidates_on_changes() {
        let max_history = 40;
        let config = Config { scrolling_history: max_history, ..Config::default() };
        let mut term = alacritty_terminal::Term::new(config, &TermSize::new(30, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        for i in 0..80 {
            parser.advance(&mut term, format!("log {i}\r\n").as_bytes());
        }
        let snapshot = Snapshot::copy(&term);
        let cache = ShiftCache::default();
        assert_eq!(cache.shift(&snapshot, &term, max_history, 1, false), Some(0));
        // Scrolling the viewport does not invalidate the cached shift.
        term.scroll_display(Scroll::Delta(10));
        assert_eq!(cache.shift(&snapshot, &term, max_history, 1, false), Some(0));
        // Pending output (dirty proxy) bypasses the cache without staling it.
        for i in 80..85 {
            parser.advance(&mut term, format!("log {i}\r\n").as_bytes());
        }
        assert_eq!(cache.shift(&snapshot, &term, max_history, 1, true), Some(5));
        // Once Wakeup bumps `seen` and clears `dirty`, the new shift is cached.
        assert_eq!(cache.shift(&snapshot, &term, max_history, 2, false), Some(5));
        // The parser wakes the UI only after a whole batch, and lets go of the terminal in
        // between: rows can have moved with nothing to show for it yet.
        for i in 85..88 {
            parser.advance(&mut term, format!("log {i}\r\n").as_bytes());
        }
        assert_eq!(cache.shift(&snapshot, &term, max_history, 2, false), Some(8));
        // Clearing history or entering alt screen invalidates even with the same `seen`.
        parser.advance(&mut term, b"\x1b[?1049h");
        assert_eq!(cache.shift(&snapshot, &term, max_history, 2, false), None);
        parser.advance(&mut term, b"\x1b[?1049l");
        assert_eq!(cache.shift(&snapshot, &term, max_history, 2, false), Some(8));
        term.resize(TermSize::new(20, 4));
        assert_eq!(cache.shift(&snapshot, &term, max_history, 2, false), None);
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_search_shift_cache_on_idle_frames() {
        let max_history = 100_000;
        let config = Config { scrolling_history: max_history, ..Config::default() };
        let mut term = alacritty_terminal::Term::new(config, &TermSize::new(120, 40), VoidListener);
        let mut parser: Processor = Processor::new();
        let mut text = String::new();
        for i in 0..100_050 {
            text.push_str(&format!(
                "2026-12-10T12:{:02}:{:02}Z INFO worker-{} GET /api/items/{i} 200 {}ms\r\n",
                i / 60 % 60,
                i % 60,
                i % 16,
                i % 389,
            ));
        }
        parser.advance(&mut term, text.as_bytes());
        let snapshot = Snapshot::copy(&term);
        let cache = ShiftCache::default();
        // Warm up cache once (like `search_done` does).
        assert_eq!(cache.shift(&snapshot, &term, max_history, 1, false), Some(0));

        let frames = 200u32;
        let start = Instant::now();
        for _ in 0..frames {
            assert_eq!(std::hint::black_box(cache.shift(&snapshot, &term, max_history, 1, false)), Some(0));
        }
        let cached = start.elapsed() / frames;
        let uncached_runs = 5u32;
        let start = Instant::now();
        for _ in 0..uncached_runs {
            assert_eq!(std::hint::black_box(snapshot.shift(&term, max_history)), Some(0));
        }
        let uncached = start.elapsed() / uncached_runs;
        println!("search_view shift (100k full log, idle):      uncached {uncached:?}/frame, cached {cached:?}/frame");

        // Live streaming output (3 new lines per frame, before the 250ms background refresh).
        let stream_frames = 20u32;
        let mut next = 100_050usize;
        let mut stream_took = Duration::ZERO;
        for f in 0..stream_frames {
            let mut batch = String::new();
            for _ in 0..3 {
                batch.push_str(&format!(
                    "2026-12-10T12:{:02}:{:02}Z INFO worker-{} GET /api/items/{next} 200 {}ms\r\n",
                    next / 60 % 60,
                    next % 60,
                    next % 16,
                    next % 389,
                ));
                next += 1;
            }
            parser.advance(&mut term, batch.as_bytes());
            let start = Instant::now();
            let moved = cache.shift(&snapshot, &term, max_history, 2 + f as u64, false);
            stream_took += start.elapsed();
            assert_eq!(moved, Some(((f + 1) * 3) as usize));
        }
        println!(
            "search_view shift (100k full log, streaming): uncached {uncached:?}/frame, shift_near {:?}/frame",
            stream_took / stream_frames,
        );
    }
}
