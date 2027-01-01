//! A column of rows inside a page that scrolls, of which only those in view are built. The page
//! looks and works as if all were there: the column is as tall, Tab goes through every row in
//! order, and a screen reader gets them all.
//!
//! gpui's `list` and `uniform_list` scroll by themselves; this is for rows that scroll along with
//! the rest of their page.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher as _};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Style,
    TextStyle, Window, div, point, prelude::*, px, relative, size,
};

type BuildRow = Box<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

/// The rows of `old` that differ from `new`, past their shared start and end, and how many
/// rows of `new` take their place.
pub fn changed_rows<T: PartialEq>(old: &[T], new: &[T]) -> (std::ops::Range<usize>, usize) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    (start..old.len() - end, new.len() - start - end)
}

/// Rows `0..count`, each made by `row`. Every row is built once to learn how tall it is, and
/// again when `look` changes: it stands for all that a row's height depends on beside the text
/// style and the window's width, such as which rows are unfolded.
pub fn rows_in_view(
    id: impl Into<ElementId>,
    count: usize,
    look: impl Hash,
    row: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> RowsInView {
    let mut hasher = DefaultHasher::new();
    look.hash(&mut hasher);
    RowsInView { id: id.into(), count, look: hasher.finish(), height: None, keep: vec![], tab_stops: true, row: Box::new(row) }
}

pub struct RowsInView {
    id: ElementId,
    count: usize,
    look: u64,
    height: Option<Pixels>,
    keep: Vec<usize>,
    tab_stops: bool,
    row: BuildRow,
}

impl RowsInView {
    /// Every row is this tall, so none has to be built to measure it.
    pub fn row_height(mut self, height: Pixels) -> Self {
        self.height = Some(height);
        self
    }

    /// Rows built even out of view: those with something in them that a frame without them
    /// would lose, such as how far it is scrolled.
    pub fn keep(mut self, rows: Vec<usize>) -> Self {
        self.keep = rows;
        self
    }

    /// Nothing in the rows takes the keyboard, so the ends of the column don't have to be there
    /// for Tab.
    pub fn without_tab_stops(mut self) -> Self {
        self.tab_stops = false;
        self
    }

    /// Row `i` and those above and below it.
    fn beside(&self, i: usize) -> std::ops::Range<usize> {
        i.saturating_sub(1)..(i + 2).min(self.count)
    }
}

/// What the rows were measured with. A frame that differs in any of it measures them again.
#[derive(Clone, PartialEq)]
struct MeasuredWith {
    count: usize,
    look: u64,
    window_width: Pixels,
    scale: f32,
    rem: Pixels,
    text: TextStyle,
}

/// Kept between frames.
#[derive(Default)]
struct Kept {
    with: Option<MeasuredWith>,
    /// Where each row starts below the first one's top, and at the end where the last one ends.
    tops: Vec<Pixels>,
    width: Pixels,
    /// The row with the keyboard focus.
    focused: Option<usize>,
}

/// This frame's rows, in order.
pub struct Frame {
    kept: Rc<RefCell<Kept>>,
    /// All rows are built and laid out in the page, to be measured with this.
    measuring: Option<MeasuredWith>,
    rows: Vec<(usize, AnyElement)>,
    layouts: Vec<LayoutId>,
}

/// The rows of `tops` (see [`Kept::tops`]) that show between `from` and `to`.
fn showing(tops: &[Pixels], from: Pixels, to: Pixels) -> std::ops::Range<usize> {
    let count = tops.len().saturating_sub(1);
    let first = tops.partition_point(|top| *top <= from).saturating_sub(1).min(count);
    first..tops.partition_point(|top| *top < to).clamp(first, count)
}

impl Element for RowsInView {
    type RequestLayoutState = Frame;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Frame) {
        let id = id.expect("it has an id");
        let kept = window.with_element_state(id, |kept: Option<Rc<RefCell<Kept>>>, _| {
            let kept = kept.unwrap_or_default();
            (kept.clone(), kept)
        });
        let with = MeasuredWith {
            count: self.count,
            look: self.look,
            window_width: window.viewport_size().width,
            scale: window.scale_factor(),
            rem: window.rem_size(),
            text: window.text_style(),
        };
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.flex_shrink = 0.;
        // A screen reader gets every row: gpui leaves out what isn't drawn.
        let all = window.is_a11y_active();
        if let Some(height) = self.height.filter(|_| !all) {
            let mut kept = kept.borrow_mut();
            if kept.with.as_ref() != Some(&with) {
                kept.tops = (0..=self.count).map(|i| height * i as f32).collect();
                kept.with = Some(with.clone());
            }
        }
        if !all && kept.borrow().with.as_ref() == Some(&with) {
            style.size.height = kept.borrow().tops.last().copied().unwrap_or_default().into();
            let layout = window.request_layout(style, [], cx);
            return (layout, Frame { kept, measuring: None, rows: vec![], layouts: vec![] });
        }
        style.display = gpui::Display::Flex;
        style.flex_direction = gpui::FlexDirection::Column;
        let mut rows: Vec<(usize, AnyElement)> = (0..self.count).map(|i| (i, (self.row)(i, window, cx))).collect();
        let layouts: Vec<LayoutId> = rows.iter_mut().map(|(_, row)| row.request_layout(window, cx)).collect();
        let layout = window.request_layout(style, layouts.iter().copied(), cx);
        (layout, Frame { kept, measuring: Some(with), rows, layouts })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut focused = None;
        if let Some(with) = frame.measuring.take() {
            let mut tops: Vec<Pixels> = frame.layouts.iter().map(|row| window.layout_bounds(*row).top() - bounds.top()).collect();
            tops.push(bounds.size.height);
            for (i, row) in &mut frame.rows {
                if row.prepaint(window, cx).is_some() {
                    focused = Some(*i);
                }
            }
            *frame.kept.borrow_mut() = Kept { with: Some(with), tops, width: bounds.size.width, focused };
            return;
        }
        let mut kept = frame.kept.borrow_mut();
        if self.height.is_none() && kept.width != bounds.size.width {
            // Something besides the window made the page narrower or wider: measure next frame.
            kept.with = None;
            window.request_animation_frame();
        }
        let mask = window.content_mask().bounds;
        let mut build: BTreeSet<usize> = showing(&kept.tops, mask.top() - bounds.top(), mask.bottom() - bounds.top()).collect();
        build.extend(self.keep.iter().copied().filter(|i| *i < self.count));
        // Tab and Shift+Tab go to the next row built, and a row left out loses the focus. So the ends
        // of the column are always there to go in by, and so are the row that had the focus in the
        // last frame and its neighbors, where the focus may have gone since.
        if self.tab_stops && self.count > 0 {
            build.extend([0, self.count - 1]);
        }
        if let Some(i) = kept.focused.filter(|i| *i < self.count) {
            build.extend(self.beside(i));
        }
        let mut built = BTreeSet::new();
        while let Some(i) = build.pop_first() {
            if !built.insert(i) {
                continue;
            }
            let mut row = div().w(bounds.size.width).child((self.row)(i, window, cx)).into_any_element();
            row.layout_as_root(size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent), window, cx);
            if row.prepaint_at(bounds.origin + point(px(0.), kept.tops[i]), window, cx).is_some() {
                focused = Some(i);
                build.extend(self.beside(i));
            }
            frame.rows.push((i, row));
        }
        // Tab follows the order they are painted in.
        frame.rows.sort_by_key(|(i, _)| *i);
        kept.focused = focused;
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        frame: &mut Frame,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        for (_, row) in &mut frame.rows {
            row.paint(window, cx);
        }
    }
}

impl IntoElement for RowsInView {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::showing;
    use gpui::px;

    #[test]
    fn the_rows_showing_are_those_that_overlap_the_view() {
        let tops = [0., 10., 30., 30., 45.].map(px);
        let rows = |from: f32, to: f32| showing(&tops, px(from), px(to));
        assert_eq!(rows(0., 45.), 0..4);
        assert_eq!(rows(-100., 5.), 0..1);
        assert_eq!(rows(10., 30.), 1..2, "a row that only touches the edge doesn't show");
        assert_eq!(rows(29., 31.), 1..4);
        assert_eq!(rows(44., 900.), 3..4);
        assert!(rows(-50., -10.).is_empty());
        assert!(showing(&[px(0.)], px(0.), px(100.)).is_empty() && showing(&[], px(0.), px(100.)).is_empty());
    }
}

/// Tried in a real (headless) window.
#[cfg(all(test, target_os = "linux"))]
mod window_tests {
    use super::*;
    use gpui::{FocusHandle, Render, ScrollHandle, WindowOptions, canvas};

    const COUNT: usize = 300;

    /// The rows built in a frame, and where.
    type Drawn = Vec<(usize, Bounds<Pixels>)>;

    /// A page with a heading, a column of rows of different heights, and a button below them.
    struct Page {
        scroll: ScrollHandle,
        rows: Rc<Vec<FocusHandle>>,
        below: FocusHandle,
        /// Extra height of row 3, as if unfolded.
        unfolded: f32,
        fixed: bool,
        /// The rows drawn in the last frame, and where.
        drawn: Rc<RefCell<Drawn>>,
        /// Where the button below the rows was drawn.
        button: Rc<RefCell<Bounds<Pixels>>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.drawn.borrow_mut().clear();
            let (drawn, handles, button) = (self.drawn.clone(), self.rows.clone(), self.button.clone());
            let (unfolded, fixed) = (self.unfolded, self.fixed);
            let rows = rows_in_view("rows", COUNT, unfolded as u32, move |i, _, _| {
                let drawn = drawn.clone();
                let height = if fixed { 20. } else { 11.5 + (i % 7) as f32 * 4. + if i == 3 { unfolded } else { 0. } };
                div()
                    .id(i)
                    .track_focus(&handles[i])
                    .h(px(height))
                    .child(canvas(move |bounds, _, _| drawn.borrow_mut().push((i, bounds)), |_, _, _, _| {}).size_full())
                    .into_any_element()
            });
            let rows = if fixed { rows.row_height(px(20.)) } else { rows };
            div().size_full().id("page").overflow_y_scroll().track_scroll(&self.scroll).child(
                div().flex().flex_col().px(px(30.)).child(div().h(px(77.))).child(rows).child(
                    div()
                        .id("below")
                        .track_focus(&self.below)
                        .h(px(40.))
                        .child(canvas(move |bounds, _, _| *button.borrow_mut() = bounds, |_, _, _, _| {}).size_full()),
                ),
            )
        }
    }

    /// Draws the page, and gives the rows built with where they are.
    type Draw<'a> = &'a mut dyn FnMut(&mut App) -> Drawn;

    fn with_page(fixed: bool, test: impl FnOnce(&gpui::Entity<Page>, Draw, gpui::AnyWindowHandle, &mut App) + 'static) {
        gpui_platform::headless().run(move |cx| {
            let mut page = None;
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    let view = cx.new(|cx| Page {
                        scroll: ScrollHandle::new(),
                        rows: Rc::new((0..COUNT).map(|_| cx.focus_handle().tab_index(0).tab_stop(true)).collect()),
                        below: cx.focus_handle().tab_index(0).tab_stop(true),
                        unfolded: 0.,
                        fixed,
                        drawn: Rc::default(),
                        button: Rc::default(),
                    });
                    page = Some(view.clone());
                    view
                })
                .unwrap();
            let (page, window) = (page.unwrap(), gpui::AnyWindowHandle::from(window));
            let drawn = page.read(cx).drawn.clone();
            let view = page.clone();
            let mut draw = move |cx: &mut App| {
                view.update(cx, |_, cx| cx.notify());
                cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                let mut drawn = drawn.borrow().clone();
                drawn.sort_by_key(|(i, _)| *i);
                drawn
            };
            test(&page, &mut draw, window, cx);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn the_rows_built_are_where_they_would_be_among_all() {
        with_page(false, |page, draw, _, cx| {
            // Opening the window drew it once: another look each time, for all rows to be measured.
            for unfolded in [120., 0.] {
                page.update(cx, |page, _| page.unfolded = unfolded);
                page.read(cx).scroll.set_offset(point(px(0.), px(0.)));
                let all = draw(cx);
                assert_eq!(all.len(), COUNT, "measured");
                let below = *page.read(cx).button.borrow();
                for scrolled in [0., -40., -77., -1234.5, -2500., -100_000.] {
                    page.read(cx).scroll.set_offset(point(px(0.), px(scrolled)));
                    let drawn = draw(cx);
                    // What is below the rows moves as the page does, which gpui does by whole pixels.
                    let offset = page.read(cx).button.borrow().top() - below.top();
                    let asked = page.read(cx).scroll.offset().y;
                    assert!((offset - asked).abs() < px(1.), "what is below the rows moved by {offset}, not {asked}");
                    assert!(drawn.len() < COUNT / 2, "only some of them");
                    let view = page.read(cx).scroll.bounds();
                    for (i, bounds) in &all {
                        let mut expected = *bounds;
                        expected.origin.y += offset;
                        let shows = expected.top() < view.bottom() && expected.bottom() > view.top();
                        let found = drawn.iter().find(|(row, _)| row == i);
                        assert!(!shows || found.is_some(), "row {i} shows at {scrolled}");
                        assert!(found.is_none_or(|(_, found)| *found == expected), "row {i} at {scrolled}: {found:?}, not {expected:?}");
                    }
                }
            }
        });
    }

    #[test]
    fn rows_of_a_known_height_are_never_all_built() {
        with_page(true, |page, draw, _, cx| {
            assert!(draw(cx).len() < COUNT / 2);
            let below = *page.read(cx).button.borrow();
            assert_eq!(below.top(), px(77. + 20. * COUNT as f32));
        });
    }

    #[test]
    fn tab_goes_through_every_row_in_order_and_back() {
        for fixed in [false, true] {
            with_page(fixed, move |page, draw, window, cx| {
                // The second frame has only the rows in view.
                draw(cx);
                draw(cx);
                let (rows, below) = (page.read(cx).rows.clone(), page.read(cx).below.clone());
                let mut press = |next: bool, cx: &mut App| {
                    cx.update_window(window, |_, window, cx| if next { window.focus_next(cx) } else { window.focus_prev(cx) }).unwrap();
                    draw(cx);
                    cx.update_window(window, |_, window, _| {
                        rows.iter().position(|row| row.is_focused(window)).or(below.is_focused(window).then_some(COUNT))
                    })
                    .unwrap()
                };
                for i in 0..=COUNT {
                    assert_eq!(press(true, cx), Some(i));
                }
                for i in (0..COUNT).rev() {
                    assert_eq!(press(false, cx), Some(i));
                }
            });
        }
    }
}
