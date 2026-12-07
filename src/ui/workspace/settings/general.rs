//! Settings → General: how Komando starts, how the sidebar behaves, how connections behave
//! and, on Windows, the notification area.

use super::*;

impl Workspace {
    pub(super) fn settings_general(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let startup = group(
            p,
            vec![setting_row(
                p,
                "Restore tabs on start",
                "Reopens the tabs that were open when Komando last closed.",
                switch("restore-tabs".into(), "Restore tabs on start", self.settings.restore_tabs, p)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_restore_tabs(!this.settings.restore_tabs, cx)))
                    .into_any_element(),
            )],
        );
        let sidebar = group(
            p,
            vec![
                setting_row(
                    p,
                    "Expand sidebar on hover",
                    "Slides out at the window's left edge. Ctrl+Shift+B pins it open.",
                    switch("sidebar-auto-hide".into(), "Expand sidebar on hover", self.settings.sidebar_auto_hide, p)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_sidebar_auto_hide(!this.settings.sidebar_auto_hide, cx)))
                        .into_any_element(),
                ),
                setting_row(
                    p,
                    "Close from the sidebar",
                    "On hover, a row's status dot or session count turns into ×. A middle-click on a row closes its sessions.",
                    self.quick_close_dropdown(p, cx),
                ),
                setting_row(
                    p,
                    "Ask before closing several sessions",
                    "When a row's × or a middle-click would close more than one of its sessions.",
                    Self::setting_switch(
                        "confirm-close-all",
                        "Ask before closing several sessions",
                        self.settings.confirm_close_all,
                        p,
                        cx,
                        |s, on| s.confirm_close_all = on,
                        Self::save_settings_and_notify,
                    ),
                ),
                setting_row(
                    p,
                    "Show Bluetooth serial ports",
                    "Lists them under Serial in the sidebar. They stay listed for as long as their device is paired, in reach or not. Off, they still open by name from quick connect.",
                    Self::setting_switch(
                        "detect-bluetooth-serial",
                        "Show Bluetooth serial ports",
                        self.settings.detect_bluetooth_serial,
                        p,
                        cx,
                        |s, on| s.detect_bluetooth_serial = on,
                        Self::save_settings_and_notify,
                    ),
                ),
            ],
        );
        use crate::model::SshCompression;
        const COMPRESSION: [(SshCompression, &str); 3] =
            [(SshCompression::Off, "Off"), (SshCompression::Auto, "Auto"), (SshCompression::On, "On")];
        let compression_hint = match self.settings.ssh_compression {
            SshCompression::Off => "Fastest on a nearby network.",
            SshCompression::Auto => "Compresses connections to servers 30 ms or more away, where it makes output arrive sooner. Nearby ones stay uncompressed, which is faster there.",
            SshCompression::On => "Sends less over every connection, but can slow down output on a fast network.",
        };
        let connections = group(
            p,
            vec![
                setting_row(
                    p,
                    "Reconnect automatically",
                    "When an SSH or Telnet session loses its connection, Komando tries again for up to 10 minutes, keeping the output.",
                    Self::setting_switch(
                        "auto-reconnect",
                        "Reconnect automatically",
                        self.settings.auto_reconnect,
                        p,
                        cx,
                        |s, on| s.auto_reconnect = on,
                        Self::apply_terminal_settings,
                    ),
                ),
                setting_row(
                    p,
                    "Compress SSH traffic",
                    compression_hint,
                    Self::setting_choice(
                        "ssh-compression",
                        &COMPRESSION,
                        self.settings.ssh_compression,
                        p,
                        cx,
                        |s, mode| s.ssh_compression = mode,
                        Self::save_settings_and_notify,
                    ),
                ),
            ],
        );
        let mut tray_rows = Vec::new();
        if cfg!(windows) {
            tray_rows.push(setting_row(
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
                tray_rows.push(setting_row(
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
            .child(settings_block("Startup", p, startup))
            .child(settings_block("Sidebar", p, sidebar))
            .child(settings_block("Connections", p, connections))
            // Only Windows has the notification area switches.
            .children((!tray_rows.is_empty()).then(|| settings_block("Notification area", p, group(p, tray_rows))))
            .into_any_element()
    }

    /// Hand a changed Minimize to tray to the tray icon (Windows only), and save it.
    pub(in crate::ui::workspace) fn apply_minimize_to_tray(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if let Some(tray) = &self.tray {
            tray.set_enabled(self.settings.minimize_to_tray);
        }
        self.save_settings_and_notify(cx);
    }

    /// Settings → General → Close from the sidebar: how a sidebar row closes its Session.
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
}
