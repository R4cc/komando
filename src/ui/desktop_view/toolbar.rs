//! A Remote Desktop's toolbar, above the picture (floating over it in full screen).
//!
//! Left, what you are looking at: the protocol, the remote screen's size and the zoom. Right,
//! in three groups from what you see to where it is shown: display (scaling, quality), input
//! (keys to send and pass on, view only), and full screen. Choices live in menus, so the bar
//! keeps the same layout whatever is chosen.

use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, App, ClickEvent, Context, FontWeight, SharedString, WeakEntity, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable as _};

use super::{DesktopView, DesktopViewEvent};
use crate::desktop::keys::{self, Code};
use crate::desktop::Protocol;
use crate::model::{Quality, Scaling, ViewerOptions};
use crate::theme::{AppPalette, Appearance};

const HEIGHT: f32 = 40.;

/// How wide the pane has to be for what is on the bar besides its icons: the remote screen's
/// size and the zoom, the labels, and the label of the offer to share a copied secret.
const WIDTHS: [f32; 3] = [440., 780., 970.];

/// How many of `WIDTHS` a pane `width` wide has room for.
pub(super) fn room(width: gpui::Pixels) -> usize {
    WIDTHS.iter().filter(|needed| f32::from(width) >= **needed).count()
}

const ESCAPE: Code = Code { scancode: 0x01, keysym: 0xff1b };
const PRINT_SCREEN: Code = Code { scancode: 0xe037, keysym: 0xff61 };

fn icon(name: &str) -> Icon {
    Icon::empty().path(format!("icons/{name}.svg"))
}

/// Change the view's options from a menu.
fn set(view: &WeakEntity<DesktopView>, change: impl Fn(&mut ViewerOptions) + 'static) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let view = view.clone();
    move |_, _, cx| {
        let _ = view.update(cx, |this, cx| this.change_options(&change, cx));
    }
}

/// Send a shortcut from a menu.
fn send(view: &WeakEntity<DesktopView>, keys: &'static [Code]) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let view = view.clone();
    move |_, window, cx| {
        let _ = view.update(cx, |this, cx| {
            this.send_combo(keys);
            // Back to the desktop, so typing carries on there.
            window.focus(&this.focus, cx);
        });
    }
}

impl DesktopView {
    pub(super) fn render_toolbar(&self, floating: bool, _window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.global::<Appearance>().app;
        let view = cx.entity().downgrade();
        let options = self.options;
        // The label names the setting only, so the toolbar doesn't shift when the connection
        // comes up. What Auto chose shows in the tooltip and the menu.
        let quality_label = format!("Quality: {}", options.quality.label());
        let picked = self.picked.filter(|_| options.quality == Quality::Auto);
        let quality_tooltip = match picked {
            Some(picked) => format!("Picture quality: {}, picked for this connection", picked.label()),
            None => "Picture quality".to_string(),
        };
        let protocol = self.protocol;
        let input = self.accepts_input();
        let fit_desktop = self.fit_desktop;
        // In a narrow pane (Split View) the buttons are icons, named by their tooltips, so the
        // last ones don't run off the bar.
        let room = self.pane_size().map_or(WIDTHS.len(), |pane| room(pane.width));
        let labels = room >= 2;

        // What you are looking at.
        let (w, h) = self.remote_size;
        let zoom = self.placement.get().map(|pl| pl.zoom.round() as u32).filter(|_| w > 0 && self.image.is_some());
        let status = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .overflow_hidden()
            .child(tag(protocol.label(), p))
            .when(room >= 1 && w > 0 && h > 0, |el| {
                el.child(
                    crate::ui::widgets::tabular(div())
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(format!("{w} × {h}")),
                )
            })
            .when_some(zoom.filter(|_| room >= 1), |el, zoom| {
                el.child(crate::ui::widgets::tabular(div()).flex_shrink_0().text_size(px(12.)).text_color(p.text_faint).child(format!("{zoom}%")))
            });

        // Display: how the picture fills the pane, and how much detail it has.
        let scale_menu = {
            let view = view.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let mut menu = menu.min_w(px(240.)).label("Scaling");
                for (scaling, label) in [
                    (Scaling::Fit, "Fit to window"),
                    (Scaling::Actual, "Actual size (100%)"),
                    (Scaling::Stretch, "Stretch to fill"),
                ] {
                    menu = menu.item(
                        PopupMenuItem::new(label).checked(options.scaling == scaling).on_click(set(&view, move |o| o.scaling = scaling)),
                    );
                }
                if protocol == Protocol::Rdp {
                    let on = fit_desktop;
                    menu = menu.separator().item(
                        PopupMenuItem::new("Resize remote desktop to window")
                            .checked(on)
                            .on_click(set(&view, move |o| o.match_window = Some(!on))),
                    );
                }
                menu
            }
        };
        let quality_menu = {
            let view = view.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let mut menu = menu.min_w(px(260.)).label("Picture quality · reconnects");
                for quality in Quality::ALL {
                    let row = move |_: &mut Window, _: &mut App| {
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(quality.label())
                            .child(div().text_size(px(12.)).text_color(p.text_faint).child(match (quality, picked) {
                                (Quality::Auto, Some(picked)) => {
                                    SharedString::from(format!("{} for this connection", picked.label()))
                                }
                                _ => SharedString::from(quality.describe(protocol)),
                            }))
                    };
                    menu = menu.item(
                        PopupMenuItem::element(row).checked(options.quality == quality).on_click(set(&view, move |o| o.quality = quality)),
                    );
                }
                menu
            }
        };

        // Input: keys this PC's keyboard can't send, which keys pass on, and view only.
        let keys_menu = {
            let view = view.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                const CTRL_ALT_DEL: &[Code] = &[keys::CONTROL, keys::ALT, keys::DELETE];
                const WINDOWS: &[Code] = &[keys::WINDOWS];
                const TASK_MANAGER: &[Code] = &[keys::CONTROL, keys::SHIFT, ESCAPE];
                const PRINT: &[Code] = &[PRINT_SCREEN];
                let mut menu = menu.min_w(px(280.)).label("Send");
                for (label, keys) in [
                    ("Ctrl+Alt+Del", CTRL_ALT_DEL),
                    ("Windows key", WINDOWS),
                    ("Ctrl+Shift+Esc", TASK_MANAGER),
                    ("Print Screen", PRINT),
                ] {
                    menu = menu.item(PopupMenuItem::new(label).disabled(!input).on_click(send(&view, keys)));
                }
                // Taking keys from this PC needs Windows' keyboard hook (ADR 0013); elsewhere
                // these options would do nothing, so they are not offered.
                if cfg!(windows) {
                    menu = menu
                        .separator()
                        .label("Pass to the remote desktop")
                        .item(
                            PopupMenuItem::new("Windows key and shortcuts")
                                .checked(options.send_shortcuts)
                                .on_click(set(&view, |o| o.send_shortcuts = !o.send_shortcuts)),
                        )
                        .item(
                            PopupMenuItem::new("Media keys (play, pause, next)")
                                .checked(options.send_media_keys)
                                .on_click(set(&view, |o| o.send_media_keys = !o.send_media_keys)),
                        )
                        .item(
                            PopupMenuItem::new("Volume keys")
                                .checked(options.send_volume_keys)
                                .on_click(set(&view, |o| o.send_volume_keys = !o.send_volume_keys)),
                        );
                }
                menu.separator().label("Clipboard").item(
                    PopupMenuItem::new("Share text with this PC")
                        .checked(options.share_clipboard)
                        .on_click(set(&view, |o| o.share_clipboard = !o.share_clipboard)),
                )
            }
        };

        let scaling_icon = match options.scaling {
            Scaling::Fit => "shrink",
            Scaling::Actual => "scan",
            Scaling::Stretch => "expand",
        };
        // The toolbar's buttons in the text color, like the rest of the chrome. A ghost button
        // takes the theme's secondary foreground, an accent (orange) in some light themes.
        let plain = ButtonCustomVariant::new(cx).foreground(p.text).hover(p.hover).active(p.active);
        // A Vault secret on the clipboard waits to be asked for (see `offer_clipboard_with`).
        let withheld = self.withheld.filter(|_| input && options.shares_clipboard());
        let controls = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .when_some(withheld, |el, kind| {
                el.child(
                    Button::new("rd-share-secret")
                        .custom(plain)
                        .small()
                        .icon(icon("key-round"))
                        .when(room >= 3, |el| el.label(format!("Share copied {kind}")))
                        .tooltip(format!("The {kind} you copied from the vault stays off this desktop's clipboard until you share it"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.share_withheld(window, cx))),
                )
                .child(divider(p))
            })
            .child(
                Button::new("rd-scaling")
                    .custom(plain)
                    .small()
                    .icon(icon(scaling_icon))
                    .when(labels, |el| el.label(options.scaling.label()).dropdown_caret(true))
                    .tooltip("Scaling")
                    .dropdown_menu(scale_menu),
            )
            .child(
                Button::new("rd-quality")
                    .custom(plain)
                    .small()
                    .icon(icon("gauge"))
                    // Named, so "High" doesn't need the gauge to be read as the picture's quality.
                    .when(labels, |el| el.label(quality_label).dropdown_caret(true))
                    .tooltip(quality_tooltip)
                    .dropdown_menu(quality_menu),
            )
            .child(divider(p))
            .child(
                Button::new("rd-keys")
                    .custom(plain)
                    .small()
                    .icon(icon("keyboard"))
                    // The caret only beside a label: an icon-only button is a fixed square it
                    // spills out of.
                    .when(labels, |el| el.label("Keys").dropdown_caret(true))
                    .tooltip("Keyboard")
                    .dropdown_menu(keys_menu),
            )
            // Input: both choices shown in one capsule, the current one raised, so it reads as
            // a state rather than a command. Neutral in every theme (the selection color is an
            // accent in some), with concentric corners: 8 outside, 2 of padding, 6 inside.
            .child({
                let view_only = options.view_only;
                let choice = |id: &'static str, glyph: &'static str, label: &'static str, on: bool, tip: &'static str| {
                    let fg = if on { p.text } else { p.text_muted };
                    div()
                        .id(id)
                        .role(gpui::Role::RadioButton)
                        .aria_label(label)
                        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                        // With the capsule's 2px around it, as tall as the small buttons beside
                        // it (24px).
                        .h(px(20.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(p.corner(6.))
                        .text_size(px(12.))
                        .font_weight(crate::theme::MEDIUM)
                        .text_color(fg)
                        // Raised: lighter than the track in both themes (a dark theme's card
                        // surface is darker than its track and would look pressed in).
                        .when(on, |el| {
                            el.bg(if p.dark { p.text.opacity(0.14) } else { p.surface })
                                .border_1()
                                .border_color(p.border.blend(p.text.opacity(0.08)))
                        })
                        .when(!on, |el| {
                            el.border_1()
                                .border_color(gpui::transparent_black())
                                .cursor_pointer()
                                .hover(move |s| s.text_color(p.text))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.change_options(|o| o.view_only = label == "View only", cx)
                                }))
                        })
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
                        .child(icon(glyph).size(px(13.)).text_color(fg))
                        .when(labels, |el| el.child(label))
                };
                div()
                    .id("rd-input")
                    .role(gpui::Role::RadioGroup)
                    .aria_label("Input")
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(p.corner(8.))
                    .bg(p.text.opacity(0.06))
                    .child(choice("rd-control", "mouse-pointer-2", "Control", !view_only, "Your mouse and keyboard reach the desktop"))
                    .child(choice("rd-view-only", "eye", "View only", view_only, "Only watch: input stays in Komando"))
            })
            .child(divider(p))
            .child(
                Button::new("rd-window")
                    .custom(plain)
                    .small()
                    .icon(icon("square-arrow-out-up-right"))
                    .tooltip("Move to new window")
                    .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                        if window.is_fullscreen() {
                            window.toggle_fullscreen();
                        }
                        cx.emit(DesktopViewEvent::MoveToNewWindow);
                    })),
            )
            .child({
                Button::new("rd-fullscreen")
                    .custom(plain)
                    .small()
                    .icon(icon(if floating { "minimize-2" } else { "maximize-2" }))
                    .tooltip(if floating { "Exit full screen" } else { "Full screen" })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        window.toggle_fullscreen();
                        this.toolbar_out = false;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))
            });

        let bar = div()
            .h(px(HEIGHT))
            .flex()
            .items_center()
            .gap(px(if room >= 1 { 12. } else { 4. }))
            .pl(px(if room >= 1 { 12. } else { 6. }))
            .pr(px(6.))
            .text_size(px(12.5))
            .text_color(p.text)
            .child(status)
            .child(div().flex_1())
            .child(controls);

        if !floating {
            // Over a fitted picture the bar sits on the pane like the picture does; over one
            // that fills the pane, a hairline keeps the two apart.
            let rule = options.scaling != Scaling::Fit;
            // No fill of its own: it sits on the pane's surface, like the picture.
            return bar.flex_shrink_0().w_full().when(rule, |el| el.border_b_1().border_color(p.border)).into_any_element();
        }
        // Full screen: out of the way at the top edge until the pointer reaches it.
        let out = self.toolbar_out;
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .map(|el| {
                if out {
                    el.pt(px(8.)).child(
                        // Clicks on it stay with it, never reaching the desktop below.
                        bar.id("rd-toolbar-floating")
                            .occlude()
                            .rounded(p.corner(12.))
                            .border_1()
                            .border_color(p.border)
                            .bg(p.surface)
                            .min_w(px(520.)),
                    )
                } else {
                    // A tab hanging from the top edge says where it is, standing out on any
                    // desktop; pointing at it brings the toolbar out too.
                    let corner = p.corner(10.);
                    el.child(
                        div()
                            .id("rd-toolbar-handle")
                            .occlude()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(26.))
                            .pl(px(10.))
                            .pr(px(12.))
                            .rounded_bl(corner)
                            .rounded_br(corner)
                            .border_1()
                            .border_t_0()
                            .border_color(p.border)
                            .bg(p.surface)
                            .shadow(vec![gpui::BoxShadow {
                                color: gpui::black().opacity(0.35),
                                offset: gpui::point(px(0.), px(2.)),
                                blur_radius: px(8.),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                            .cursor_pointer()
                            .text_size(px(12.))
                            .font_weight(crate::theme::MEDIUM)
                            .text_color(p.text)
                            .child(crate::ui::widgets::icon_el("chevron-down", 14., p.brand))
                            .child("Toolbar")
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                if *hovered && !this.toolbar_out {
                                    this.toolbar_out = true;
                                    cx.notify();
                                }
                            })),
                    )
                }
            })
            .into_any_element()
    }
}

/// A small outlined label: the protocol. (View only shows as its toggle, selected.)
fn tag(text: &'static str, p: AppPalette) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px(px(5.))
        .rounded(p.corner(4.))
        .border_1()
        // Neutral, not the brand pair: in themes whose selection color is their primary
        // color, brand text on brand_soft is one color and the label vanished.
        .border_color(p.border)
        .bg(p.muted)
        .text_size(px(10.))
        .line_height(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.muted_text)
        .child(SharedString::from(text))
}

fn divider(p: AppPalette) -> impl IntoElement {
    div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(p.border)
}
