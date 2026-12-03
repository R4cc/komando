//! Settings → Remote desktop: the defaults RDP and VNC connections start with.

use super::*;

impl Workspace {
    pub(super) fn settings_remote_desktop(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (fit, shared) = (self.settings.rdp_fit_desktop, self.settings.vnc_shared);
        group(
            p,
            vec![
                setting_row(
                    p,
                    "RDP: resize the desktop to the window",
                    "The server sizes the desktop to fit the window, instead of the picture being scaled. A host keeps \
                     its own choice once it's changed in the toolbar. Applies from the next connection.",
                    Self::setting_switch(
                        "rdp-fit-desktop",
                        "Resize RDP desktops to the window",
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
            ],
        )
    }
}
