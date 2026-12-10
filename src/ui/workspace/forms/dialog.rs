//! The frame both forms and the single-page dialogs share: header, rail, footer and errors.

use super::*;

/// A dialog's footer: an optional action on the left, the error in the room between (on the
/// buttons' row, so it appearing doesn't move them), then the buttons.
pub(in crate::ui::workspace) fn footer_row(
    error: Option<&str>, left: Option<AnyElement>, buttons: impl IntoIterator<Item = AnyElement>, p: AppPalette,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(24.))
        .py(px(14.))
        .flex()
        .items_center()
        .gap(px(8.))
        .border_t_1()
        .border_color(p.border)
        .children(left)
        .child(div().flex_1().min_w_0().flex().children(error.map(|message| crate::ui::widgets::error_box(message.to_string(), p))))
        .children(buttons)
        .into_any_element()
}

pub(in crate::ui::workspace) fn form_header(badge: AnyElement, title: String, subtitle: String, p: AppPalette) -> AnyElement {
    div()
        .flex_shrink_0()
        .pl(px(24.))
        // Room for the dialog's close button in the top-right corner.
        .pr(px(56.))
        .pt(px(22.))
        .pb(px(18.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(badge)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
                .child(div().truncate().text_size(px(12.5)).text_color(p.text_muted).child(subtitle)),
        )
        .into_any_element()
}

pub(in crate::ui::workspace) fn form_footer(id: &'static str, ok_label: &'static str, error: Option<&str>, p: AppPalette, cx: &mut Context<Workspace>) -> AnyElement {
    footer_row(
        error,
        None,
        [
            button((id, 1usize), "Cancel", ButtonKind::Ghost, p)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.cancel_overlay(window, cx)))
                .into_any_element(),
            button((id, 2usize), ok_label, ButtonKind::Primary, p)
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.submit_form(window, cx)))
                .into_any_element(),
        ],
        p,
    )
}

/// Width of the tabbed forms with their rail labeled; narrower windows get
/// `NARROW_FORM_WIDTH` and a rail of icons.
pub(in crate::ui::workspace) const WIDE_FORM_WIDTH: f32 = 820.;

const NARROW_FORM_WIDTH: f32 = 560.;

/// The tabbed forms keep one height on every page, so switching pages doesn't make the
/// dialog jump; a shorter window shrinks it and the page scrolls.
const FORM_HEIGHT: f32 = 600.;

/// The host form, wider and taller on every page: its Sessions page has a list of the host's
/// sessions beside the one picked. A window too narrow for it gets it as wide as fits, down
/// to `WIDE_FORM_WIDTH`.
pub(in crate::ui::workspace) const HOST_FORM_WIDTH: f32 = 1080.;
const HOST_FORM_HEIGHT: f32 = 720.;

const RAIL_WIDTH: f32 = 220.;

const NARROW_RAIL_WIDTH: f32 = 60.;

/// What a tabbed form's rail shows: what is being edited, and its pages.
pub(super) struct FormFrame<'a> {
    /// Prefix of its element ids.
    pub(super) id: &'static str,
    pub(super) icon: &'a str,
    pub(super) color: Hsla,
    pub(super) title: String,
    pub(super) subtitle: String,
    /// Each page with a short note (a count) beside its name.
    pub(super) tabs: &'a [(FormTab, Option<String>)],
    pub(super) current: FormTab,
    /// A project's form rather than a host's.
    pub(super) project: bool,
    /// Wider than `WIDE_FORM_WIDTH`, and taller, while the rail is labelled (the host form).
    pub(super) width: Option<f32>,
    /// A button on the right of the page's title, for the page as a whole.
    pub(super) action: Option<AnyElement>,
    /// The page fills the room under its title and scrolls its own parts, rather than
    /// scrolling as a whole.
    pub(super) fill: bool,
}

/// A host or project form: a rail on the left with what is edited and its pages, the open
/// page on the right with Save and Cancel below it.
pub(super) fn form_dialog(
    frame: FormFrame,
    wide: bool,
    page: AnyElement,
    footer: AnyElement,
    p: AppPalette,
    cx: &mut Context<Workspace>,
    pick: impl Fn(&mut Workspace, FormTab) + Clone + 'static,
) -> AnyElement {
    // The rail is drawn like the sidebar and the Settings page's list.
    let np = p.navigation();
    let identity = if wide {
        div()
            .px(px(6.))
            .pt(px(6.))
            .pb(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(badge(frame.icon, frame.color, 40.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(np.text)
                            .child(frame.title.clone()),
                    )
                    .child(div().text_size(px(12.)).line_height(px(16.)).text_color(np.text_muted).child(frame.subtitle.clone())),
            )
    } else {
        div().pt(px(4.)).pb(px(14.)).flex().justify_center().child(badge(frame.icon, frame.color, 32.))
    };
    let tabs = frame.tabs.iter().map(|(tab, note)| {
        let (tab, note) = (*tab, note.clone());
        let active = tab == frame.current;
        let label = tab.label();
        let pick = pick.clone();
        div()
            .id(SharedString::from(format!("{}-tab-{label}", frame.id)))
            .role(gpui::Role::Tab)
            .aria_label(label)
            .aria_selected(active)
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, np.focus))
            .h(px(36.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(np.corner(8.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(if active { np.active_text } else { np.text_muted })
            .when(active, |el| el.bg(np.active).font_weight(crate::theme::MEDIUM))
            .when(!active, |el| el.hover(|s| s.bg(np.hover).text_color(np.hover_text)))
            .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                pick(this, tab);
                cx.notify();
            }))
            .child(icon_el(tab.icon(), 16., if active { np.active_text } else { np.text_faint }))
            .when(wide, |el| {
                el.child(div().flex_1().min_w_0().truncate().child(label)).children(note.map(|note| {
                    div().flex_shrink_0().text_size(px(11.5)).text_color(if active { np.active_text } else { np.text_faint }).child(note)
                }))
            })
            .when(!wide, |el| el.justify_center().tooltip(move |window, cx| Tooltip::new(label).build(window, cx)))
    });
    let keys = div()
        .px(px(6.))
        .pb(px(4.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_size(px(11.5))
        .text_color(np.text_faint)
        .child(div().flex().items_center().gap(px(8.)).child(kbd("Enter", np)).child("Save"))
        .child(div().flex().items_center().gap(px(8.)).child(kbd("Esc", np)).child("Cancel"));
    let rail = div()
        .id(SharedString::from(format!("{}-pages", frame.id)))
        .role(gpui::Role::TabList)
        .aria_label(frame.title.clone())
        .w(px(if wide { RAIL_WIDTH } else { NARROW_RAIL_WIDTH }))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(if wide { 12. } else { 8. }))
        .bg(np.background)
        // Inside the dialog's rounded border.
        .rounded_tl(p.corner(13.))
        .rounded_bl(p.corner(13.))
        .border_r_1()
        .border_color(p.border)
        .child(identity)
        .children(tabs)
        .child(div().flex_1())
        .when(wide, |el| el.child(keys));

    let current = frame.current;
    let titles = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        // Without the rail's labels, say here what is edited.
        .when(!wide, |el| el.child(div().text_size(px(12.)).text_color(p.text_faint).child(frame.title.clone())))
        .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(current.label()))
        .children(current.about(frame.project).map(|about| div().text_size(px(12.5)).line_height(px(18.)).text_color(p.text_muted).child(about)));
    let header = div()
        .flex_shrink_0()
        .pl(px(24.))
        // Room for the dialog's close button in the top-right corner.
        .pr(px(56.))
        .pt(px(22.))
        .pb(px(18.))
        .flex()
        .items_end()
        .gap(px(16.))
        .child(titles)
        .children(frame.action.map(|action| div().flex_shrink_0().child(action)));
    let fill = frame.fill;
    let page = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                // One per page, so each page opens scrolled to its top.
                .id(SharedString::from(format!("{}-page-{}", frame.id, current.label())))
                .role(gpui::Role::TabPanel)
                .aria_label(current.label())
                .flex_1()
                .min_h_0()
                .map(|el| if fill { el.flex().flex_col().overflow_hidden() } else { el.overflow_y_scroll().px(px(24.)).pt(px(2.)).pb(px(28.)) })
                .child(page),
        )
        .child(footer);
    div()
        .id(SharedString::from(format!("{}-dialog", frame.id)))
        .role(gpui::Role::Dialog)
        .aria_label(frame.title)
        .tab_group()
        .w(px(match (wide, frame.width) {
            (true, Some(width)) => width,
            (true, None) => WIDE_FORM_WIDTH,
            (false, _) => NARROW_FORM_WIDTH,
        }))
        .h(px(if frame.width.is_some() { HOST_FORM_HEIGHT } else { FORM_HEIGHT }))
        .flex_shrink(1.)
        .min_h_0()
        .flex()
        .child(rail)
        .child(page)
        .into_any_element()
}

/// A one-page form: header and footer stay put, the middle scrolls.
pub(in crate::ui::workspace) fn single_dialog(id: &'static str, aria: &'static str, header: AnyElement, body: AnyElement, footer: AnyElement) -> AnyElement {
    div()
        .id(SharedString::from(format!("{id}-dialog")))
        .role(gpui::Role::Dialog)
        .aria_label(aria)
        .tab_group()
        .w(px(NARROW_FORM_WIDTH))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(div().id(id).flex_1().min_h_0().overflow_y_scroll().px(px(24.)).pb(px(22.)).child(body))
        .child(footer)
        .into_any_element()
}
