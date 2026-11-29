//! Settings → Remote desktop.

use super::*;

impl Workspace {
    pub(super) fn settings_remote_desktop(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (fit, shared) = (self.settings.rdp_fit_desktop, self.settings.vnc_shared);
        let trusted = std::fs::read_to_string(self.data_dir.join(crate::desktop::trust::FILE))
            .map(|text| text.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(0);
        group(
            p,
            vec![
                setting_row(
                    p,
                    "RDP: fit the desktop to the window",
                    "Applies from the next connection.",
                    Self::setting_switch(
                        "rdp-fit-desktop",
                        "Fit RDP desktops to the window",
                        fit,
                        p,
                        cx,
                        |s, on| s.rdp_fit_desktop = on,
                        Self::save_settings_and_notify,
                    ),
                ),
                setting_row(
                    p,
                    "VNC: share the desktop",
                    "Off disconnects other viewers. Applies from the next connection.",
                    Self::setting_switch("vnc-shared", "Share VNC desktops", shared, p, cx, |s, on| s.vnc_shared = on, Self::save_settings_and_notify),
                ),
                setting_row(
                    p,
                    "Trusted RDP certificates",
                    &match trusted {
                        0 => "None yet.".to_string(),
                        1 => "1 server.".to_string(),
                        n => format!("{n} servers."),
                    },
                    button("rdp-forget-certificates", "Forget all", ButtonKind::Secondary, p)
                        .when(trusted == 0, |el| el.opacity(0.5).cursor_default().hover(|s| s).active(|s| s))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if trusted > 0 {
                                match std::fs::remove_file(this.data_dir.join(crate::desktop::trust::FILE)) {
                                    Ok(()) => this.show_toast("Trusted RDP certificates forgotten.", cx),
                                    Err(err) => this.show_toast(format!("Could not forget the certificates: {err}"), cx),
                                }
                            }
                        }))
                        .into_any_element(),
                ),
            ],
        )
    }
}
