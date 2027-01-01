//! Settings → General: how Komando starts, how the sidebar behaves, how connections behave
//! and, on Windows, the notification area.

use super::*;

impl Workspace {
    pub(super) fn settings_general(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let mut startup_rows = vec![setting_row(
            p,
            "On launch",
            "What Komando opens when it starts: nothing, your last open tabs, a local shell, or a saved host.",
            self.on_launch_dropdown(p, cx),
        )];
        if let crate::model::OnLaunch::Host { project, host, protocol } = &self.settings.on_launch
            && self.library.project(project).is_some_and(|proj| proj.hosts.contains(host))
            && let Some(saved) = self.library.host(host)
        {
            let offered = saved.offers(*protocol) && !crate::policy::current().blocks(*protocol);
            startup_rows.push(setting_row(
                p,
                "Open as",
                "Which session to open for that host on launch. Only sessions enabled on the host are listed.",
                self.on_launch_protocol_dropdown(*protocol, offered, p, cx),
            ));
        }
        let startup = group(p, startup_rows);
        let sidebar = group(
            p,
            vec![
                setting_row(
                    p,
                    "Expand sidebar on hover",
                    "Slides out at the window's left edge. Ctrl+Shift+B pins it open.",
                    switch("sidebar-auto-hide".into(), "Expand sidebar on hover", self.settings.sidebar_auto_hide, p)
                        .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| this.set_sidebar_auto_hide(!this.settings.sidebar_auto_hide, cx)))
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
        // One hint for every choice, so picking one doesn't resize the row under the pointer.
        let compression_hint = "Sends less over the network, which makes output arrive sooner on a slow link but \
                                later on a fast one. Auto compresses only connections to servers 30 ms or more away. \
                                Applies to new connections.";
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
                "Komando stays in the notification area when you minimize or close its last window.",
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
        self.sync_tray();
        self.save_settings_and_notify(cx);
    }

    /// Settings → General → On launch: hybrid dropdown for the common choices (nothing, restore
    /// tabs, standalone local shells) plus a searchable picker for hosts and project shells.
    fn on_launch_dropdown(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use crate::model::OnLaunch;
        use gpui_component::button::Button;
        use gpui_component::menu::DropdownMenu as _;

        let label = match &self.settings.on_launch {
            OnLaunch::Nothing => "Do nothing".to_string(),
            OnLaunch::RestoreTabs => "Restore last tabs".to_string(),
            OnLaunch::Shell { project: None, shell } => {
                if self.library.has_standalone_shell(shell) { shell.clone() } else { format!("{shell} (not found)") }
            }
            OnLaunch::Shell { project: Some(project_id), shell } => match self.library.project(project_id) {
                Some(project) if project.shells.iter().any(|s| s.name == *shell) => format!("{} · {shell}", project.name),
                _ => format!("{shell} (not found)"),
            },
            OnLaunch::Host { project, host, .. } => {
                match (self.library.project(project), self.library.host(host)) {
                    (Some(proj), Some(h)) if proj.hosts.contains(host) => format!("{} · {}", proj.name, h.name),
                    _ => "Host (not found)".to_string(),
                }
            }
        };
        let display = truncate_button_label(&label, 36);
        let ws = cx.entity().downgrade();
        Button::new("on-launch")
            .accessibility_label(format!("On launch: {label}"))
            .bg(p.popover)
            .text_color(p.popover_text)
            .border_color(p.input)
            .label(display)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, cx| {
                // Build menu entries lazily on open instead of cloning standalone shells every frame.
                let Some(entity) = ws.upgrade() else { return menu };
                let (current, shells) = {
                    let this = entity.read(cx);
                    let shells: Vec<String> = match &this.library.shells {
                        Some(saved) => saved.iter().map(|s| s.name.clone()).collect(),
                        None => crate::model::default_shells().into_iter().map(|s| s.name).collect(),
                    };
                    (this.settings.on_launch.clone(), shells)
                };
                let picked_from_modal = matches!(current, OnLaunch::Shell { project: Some(_), .. } | OnLaunch::Host { .. });
                let ws_nothing = ws.clone();
                menu = menu.item(
                    PopupMenuItem::new("Do nothing")
                        .checked(current == OnLaunch::Nothing)
                        .on_click(move |_, _, cx| {
                            let _ = ws_nothing.update(cx, |this, cx| this.set_on_launch(OnLaunch::Nothing, cx));
                        }),
                );
                let ws_restore = ws.clone();
                menu = menu.item(
                    PopupMenuItem::new("Restore last tabs")
                        .checked(current == OnLaunch::RestoreTabs)
                        .on_click(move |_, _, cx| {
                            let _ = ws_restore.update(cx, |this, cx| this.set_on_launch(OnLaunch::RestoreTabs, cx));
                        }),
                );
                if !shells.is_empty() {
                    menu = menu.separator();
                    for name in shells {
                        let choice = OnLaunch::Shell { project: None, shell: name.clone() };
                        let checked = current == choice;
                        let ws_shell = ws.clone();
                        menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(move |_, _, cx| {
                            let _ = ws_shell.update(cx, |this, cx| this.set_on_launch(choice.clone(), cx));
                        }));
                    }
                }
                let ws_pick = ws.clone();
                menu.separator().item(
                    PopupMenuItem::new("Choose host or project session…")
                        .checked(picked_from_modal)
                        .on_click(move |_, window, cx| {
                            let _ = ws_pick.update(cx, |this, cx| this.open_launch_picker(window, cx));
                        }),
                )
            })
            .into_any_element()
    }

    /// Settings → General → Open as: which protocol (Terminal, Files, Telnet, FTP, RDP, VNC)
    /// to open for the Host chosen in On launch.
    fn on_launch_protocol_dropdown(
        &self,
        current: Protocol,
        offered: bool,
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_component::button::Button;
        use gpui_component::menu::DropdownMenu as _;

        let label = if offered {
            current.session_label().to_string()
        } else {
            format!("{} (off)", current.session_label())
        };
        let ws = cx.entity().downgrade();
        Button::new("on-launch-protocol")
            .accessibility_label(format!("Open as: {label}"))
            .bg(p.popover)
            .text_color(p.popover_text)
            .border_color(p.input)
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(entity) = ws.upgrade() else { return menu };
                let (project, host, current, available) = {
                    let this = entity.read(cx);
                    let crate::model::OnLaunch::Host { project, host, protocol } = &this.settings.on_launch else {
                        return menu;
                    };
                    let policy = crate::policy::current();
                    let available: Vec<Protocol> = this
                        .library
                        .host(host)
                        .map(|h| h.sessions().into_iter().filter(|p| !policy.blocks(*p)).collect())
                        .unwrap_or_default();
                    (project.clone(), host.clone(), *protocol, available)
                };
                if available.is_empty() {
                    return menu.item(PopupMenuItem::new("No sessions enabled on this host").disabled(true));
                }
                for protocol in available {
                    let project = project.clone();
                    let host = host.clone();
                    let ws = ws.clone();
                    menu = menu.item(
                        PopupMenuItem::new(protocol.session_label())
                            .checked(protocol == current)
                            .on_click(move |_, _, cx| {
                                let _ = ws.update(cx, |this, cx| {
                                    this.set_on_launch(
                                        crate::model::OnLaunch::Host { project: project.clone(), host: host.clone(), protocol },
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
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

/// Cap a dropdown button's visible label so a very long project and host name cannot squeeze
/// the setting row beside it; the full name stays in the accessibility label.
fn truncate_button_label(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("{head}…") } else { text.to_string() }
}
