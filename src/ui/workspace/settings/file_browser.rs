//! Settings → File browser: what the SFTP and FTP file browsers' context menu offers.

use super::*;

impl Workspace {
    pub(super) fn settings_file_browser(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (rename, copy_to, move_to) =
            (self.settings.sftp_menu_rename, self.settings.sftp_menu_copy_to, self.settings.sftp_menu_move_to);
        let menu = group(
            p,
            vec![
                setting_row(
                    p,
                    "Rename",
                    "F2 renames either way.",
                    Self::setting_switch(
                        "sftp-menu-rename",
                        "Rename in the menu",
                        rename,
                        p,
                        cx,
                        |s, on| s.sftp_menu_rename = on,
                        Self::apply_sftp_menu_settings,
                    ),
                ),
                setting_row(
                    p,
                    "Copy to…",
                    "",
                    Self::setting_switch(
                        "sftp-menu-copy-to",
                        "Copy to in the menu",
                        copy_to,
                        p,
                        cx,
                        |s, on| s.sftp_menu_copy_to = on,
                        Self::apply_sftp_menu_settings,
                    ),
                ),
                setting_row(
                    p,
                    "Move to…",
                    "",
                    Self::setting_switch(
                        "sftp-menu-move-to",
                        "Move to in the menu",
                        move_to,
                        p,
                        cx,
                        |s, on| s.sftp_menu_move_to = on,
                        Self::apply_sftp_menu_settings,
                    ),
                ),
            ],
        );
        settings_block("Context menu", p, menu)
    }

    fn apply_sftp_menu_settings(&mut self, cx: &mut Context<Self>) {
        let extras = self.sftp_menu_extras();
        for browser in self.sessions.iter().filter_map(|s| s.ui.browser.clone()) {
            browser.update(cx, |b, _| b.menu_extras = extras);
        }
        self.save_settings(cx);
        cx.notify();
    }
}
