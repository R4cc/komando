//! The ☰ menu at the left of the title bar, and Presentation mode.
//!
//! The menu gathers what is otherwise spread over Settings and shortcuts, as an IDE's main
//! menu does: opening things, switching parts of the window on and off, and the way into
//! Settings. Presentation mode, like IntelliJ's, makes the terminal readable for people
//! watching a shared screen: a larger terminal font, the window full screen and the sidebar
//! out of the way, all put back as they were when it ends.

use super::*;
use crate::ui::popup::Popup;
use gpui::{MouseDownEvent, point};

/// What Presentation mode changed, to put back when it ends.
pub(super) struct Presentation {
    /// The sidebar was showing (`Some(true)`) or not before Presentation mode hid it; `None`
    /// if it left the sidebar alone.
    sidebar_visible: Option<bool>,
    /// Presentation mode put the window in full screen, so ending it leaves full screen.
    full_screen: bool,
}

/// The terminal font sizes Presentation mode offers in Settings.
pub(super) const PRESENTATION_FONT_SIZES: std::ops::RangeInclusive<f32> = 14.0..=48.0;

impl Workspace {
    /// The terminal's font size now: Presentation mode's while it is on. Terminals share
    /// their font, so a window in Presentation mode sets it for every window.
    pub(super) fn terminal_font_size(&self) -> f32 {
        if self.any_presentation() { self.settings.presentation_font_size } else { self.settings.font_size }
    }

    pub(super) fn presenting(&self) -> bool {
        self.w.presentation.is_some()
    }

    /// Start or end Presentation mode.
    pub(super) fn toggle_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.w.presentation.take() {
            Some(before) => {
                // Left full screen already (a desktop's toolbar can): don't go back into it.
                if before.full_screen && window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                if let Some(visible) = before.sidebar_visible {
                    self.w.sidebar_visible = visible;
                }
            }
            None => {
                let full_screen = self.settings.presentation_full_screen && !window.is_fullscreen();
                let sidebar_visible = self.settings.presentation_hide_sidebar.then_some(self.w.sidebar_visible);
                self.w.presentation = Some(Presentation { sidebar_visible, full_screen });
                if full_screen {
                    window.toggle_fullscreen();
                }
                if sidebar_visible.is_some() {
                    self.w.sidebar_visible = false;
                    self.w.sidebar_peek = false;
                    self.w.sidebar_peek_timer = None;
                    self.transfers.update(cx, |transfers, cx| transfers.close(cx));
                }
            }
        }
        self.apply_appearance(window, cx);
        if self.w.page == Page::Sessions && !self.modal_open(cx) {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    /// Settings → General → Expand sidebar on hover, also in the ☰ menu.
    pub(super) fn set_sidebar_auto_hide(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.sidebar_auto_hide = on;
        for state in self.states_mut() {
            state.sidebar_visible = !on;
            state.sidebar_peek = false;
            state.sidebar_peek_timer = None;
        }
        self.save_settings(cx);
        cx.notify();
    }

    /// Flip a terminal setting, such as the minimap, and show it in every terminal.
    fn toggle_terminal_setting(&mut self, setting: fn(&mut Settings) -> &mut bool, cx: &mut Context<Self>) {
        let on = setting(&mut self.settings);
        *on = !*on;
        self.apply_terminal_settings(cx);
    }

    /// Open the ☰ menu below its button, or close it if it is open.
    pub(super) fn toggle_main_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.w.main_menu.is_open() {
            self.w.main_menu = Popup::default();
            cx.notify();
            return;
        }
        if self.modal_open(cx) || self.w.unlock.is_some() {
            return;
        }
        let ws = cx.entity().downgrade();
        // Read now: the menu's builder must not read the Workspace (see `nav::open_row_menu`).
        let sidebar = self.w.sidebar_visible;
        let auto_hide = self.settings.sidebar_auto_hide;
        let minimap = self.settings.minimap;
        let rail = self.settings.command_rail;
        let presenting = self.presenting();
        let vault_open = self.vault.is_some();
        // Shortcut hints resolve against the Workspace, drawn every frame, so Ctrl+Shift+B
        // and the rest show from the menu's first frame instead of after the next redraw.
        let workspace_focus = self.w.focus.clone();
        // Below the button, its left edge lined up with the button's.
        let position = point(px(ISLAND_GAP + 8. + TRAFFIC_LIGHTS_WIDTH), px(TITLE_BAR_HEIGHT - 4.));
        self.w.main_menu = Popup::open(position, Self::main_menu_of, window, cx, move |menu, _, _| {
            // A toggle: its checkmark says whether it is on.
            let toggle = |label: &str, on: bool, run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
                let ws = ws.clone();
                PopupMenuItem::new(label.to_string()).checked(on).on_click(move |_, window, cx| {
                    let _ = ws.update(cx, |this, cx| {
                        this.enter(window, cx);
                        run(this, window, cx)
                    });
                })
            };
            let menu = menu
                .action_context(workspace_focus)
                .min_w(px(260.))
                .item(menu_item("Quick connect…", Some("search"), &ws, |this, window, cx| this.open_picker(window, cx)).action(Box::new(QuickConnect)))
                .item(menu_item("New window", None, &ws, |this, window, cx| this.new_window(window, cx)).action(Box::new(NewWindow)))
                .item(menu_item("New project…", None, &ws, |this, window, cx| this.open_new_project(window, cx)))
                .item(menu_item("Import…", None, &ws, |this, window, cx| this.open_settings(SettingsSection::Import, window, cx)))
                .separator()
                .label("View")
                .item(toggle("Sidebar", sidebar, |this, window, cx| this.toggle_sidebar(window, cx)).action(Box::new(ToggleSidebar)))
                .item(toggle("Expand sidebar on hover", auto_hide, |this, window, cx| {
                    this.set_sidebar_auto_hide(!this.settings.sidebar_auto_hide, cx);
                    this.focus_active(window, cx);
                }))
                .item(toggle("Minimap", minimap, |this, window, cx| {
                    this.toggle_terminal_setting(|s| &mut s.minimap, cx);
                    this.focus_active(window, cx);
                }))
                .item(toggle("Command rail", rail, |this, window, cx| {
                    this.toggle_terminal_setting(|s| &mut s.command_rail, cx);
                    this.focus_active(window, cx);
                }))
                .item(
                    toggle("Presentation mode", presenting, |this, window, cx| this.toggle_presentation(window, cx))
                        .action(Box::new(TogglePresentation)),
                )
                .separator();
            let menu = if vault_open {
                menu.item(menu_item("Lock vault", Some("lock-keyhole"), &ws, |this, _, cx| this.lock_vault(cx)).action(Box::new(LockVault)))
            } else {
                menu
            };
            menu.item(
                menu_item("Settings", Some("settings"), &ws, |this, window, cx| this.open_settings(SettingsSection::General, window, cx))
                    .action(Box::new(OpenSettings)),
            )
            .item(menu_item("Welcome tour", None, &ws, |this, window, cx| this.start_tour(window, cx)))
            .item(menu_item("About Komando", None, &ws, |this, window, cx| this.open_settings(SettingsSection::About, window, cx)))
        });
        cx.notify();
    }

    /// The ☰ button, and beside it what belongs at the window's top left: the button that
    /// brings a hidden sidebar back, and the way out of Presentation mode.
    pub(super) fn render_main_menu_buttons(&self, p: AppPalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let locked = self.w.unlock.is_some();
        let menu_open = self.w.main_menu.is_open();
        let mut buttons = vec![
            strip_action_untipped("main-menu", "menu", "Main menu", false, p)
                .size(px(30.))
                // No tooltip while the menu is open: it would cover the menu's first item.
                .when(!menu_open, |el| el.tooltip(|window, cx| Tooltip::new("Main menu").build(window, cx)))
                .aria_expanded(menu_open)
                .when(menu_open, |el| el.bg(p.open_fill()))
                .when(locked, |el| el.opacity(0.45).cursor_default())
                // Capture runs before the open menu's click-outside handler closes it.
                .capture_any_mouse_down(cx.listener_in(|this, _: &MouseDownEvent, _, _| {
                    this.w.main_menu_open_at_press = this.w.main_menu.is_open();
                }))
                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| {
                    if std::mem::take(&mut this.w.main_menu_open_at_press) {
                        if this.w.main_menu.is_open() {
                            this.w.main_menu = Popup::default();
                            cx.notify();
                        }
                        return;
                    }
                    this.toggle_main_menu(window, cx);
                }))
                .on_key_down(cx.listener_in(|this, event: &KeyDownEvent, window, cx| {
                    if pressed(event) {
                        this.toggle_main_menu(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element(),
        ];
        // The sidebar's own button hides it; this one brings it back.
        if !self.w.sidebar_visible {
            buttons.push(
                strip_action("sidebar-show", "panel-left-open", "Show sidebar (Ctrl+Shift+B)", false, p)
                    .size(px(30.))
                    .aria_expanded(false)
                    .when(locked, |el| el.opacity(0.45).cursor_default())
                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.toggle_sidebar(window, cx)))
                    .on_key_down(cx.listener_in(|this, event: &KeyDownEvent, window, cx| {
                        if pressed(event) {
                            this.toggle_sidebar(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .into_any_element(),
            );
        }
        if self.presenting() {
            buttons.push(
                div()
                    .id("presentation-exit")
                    .role(gpui::Role::Button)
                    .aria_label("Exit presentation mode")
                    .tab_index(0)
                    .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                    .h(px(24.))
                    .px(px(9.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .rounded(p.corner(7.))
                    .bg(p.brand_soft)
                    .border_1()
                    .border_color(p.brand.opacity(0.45))
                    .text_size(px(12.))
                    .font_weight(crate::theme::MEDIUM)
                    .text_color(p.active_text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.interactive_surface(p.brand_soft, p.active_text, false)))
                    // In the title bar, whose drag area is behind it: see `strip_action`.
                    .occlude()
                    .tooltip(|window, cx| Tooltip::new("Exit presentation mode (Ctrl+Shift+P)").build(window, cx))
                    .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.toggle_presentation(window, cx)))
                    .child(icon_el("presentation", 13., p.active_text))
                    .child("Presenting")
                    .child(icon_el("x", 12., p.active_text))
                    .into_any_element(),
            );
        }
        buttons
    }

    /// Beside Quick connect at the top of the sidebar: hide the sidebar. On the floated-out
    /// sidebar (Expand sidebar on hover) it keeps it open instead.
    pub(super) fn render_sidebar_hide_button(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let floating = !self.w.sidebar_visible;
        let (icon, label) = if floating { ("pin", "Keep sidebar open (Ctrl+Shift+B)") } else { ("panel-left-close", "Hide sidebar (Ctrl+Shift+B)") };
        div()
            .id("sidebar-hide")
            .role(gpui::Role::Button)
            .aria_label(label)
            .aria_expanded(self.w.sidebar_visible)
            .tab_index(0)
            .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
            .size(px(34.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(p.corner(8.))
            .border_1()
            .border_color(p.border)
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.toggle_sidebar(window, cx)))
            .on_key_down(cx.listener_in(|this, event: &KeyDownEvent, window, cx| {
                if pressed(event) {
                    this.toggle_sidebar(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(icon_el(icon, 15., p.text_muted))
            .into_any_element()
    }
}

/// Enter or Space on a focused button.
fn pressed(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space")
}
