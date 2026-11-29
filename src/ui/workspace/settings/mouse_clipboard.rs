//! Settings → Mouse & clipboard.

use super::*;

impl Workspace {
    pub(super) fn settings_mouse_clipboard(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use crate::model::{LinkClick, RightClick};
        let pointer = &self.settings.pointer;
        // A switch row for one of the pointer settings.
        let toggle = |id: &'static str, label: &'static str, hint: &'static str, on: bool, set: fn(&mut Settings, bool), cx: &mut Context<Self>| {
            setting_row(p, label, hint, Self::setting_switch(id, label, on, p, cx, set, Self::apply_terminal_settings))
        };
        const RIGHT_CLICKS: [(RightClick, &str); 3] =
            [(RightClick::Menu, "Menu"), (RightClick::Paste, "Paste"), (RightClick::CopyOrPaste, "Copy or paste")];
        const LINK_CLICKS: [(LinkClick, &str); 3] =
            [(LinkClick::Ctrl, "Ctrl+click"), (LinkClick::Alt, "Alt+click"), (LinkClick::Click, "Click")];
        let right_click = Self::setting_choice(
            "right-click",
            &RIGHT_CLICKS,
            pointer.right_click,
            p,
            cx,
            |s, click| s.pointer.right_click = click,
            Self::apply_terminal_settings,
        );
        let link_click = Self::setting_choice(
            "link-click",
            &LINK_CLICKS,
            pointer.link_click,
            p,
            cx,
            |s, click| s.pointer.link_click = click,
            Self::apply_terminal_settings,
        );
        let right_click_hint = match pointer.right_click {
            RightClick::Menu => "",
            RightClick::Paste => "Ctrl+right-click opens the menu.",
            RightClick::CopyOrPaste => "Copies the selection if there is one, otherwise pastes. Ctrl+right-click opens the menu.",
        };
        let link_hint = match pointer.link_click {
            LinkClick::Click => "Dragging over a link still selects it. Ctrl+click also works in programs that use the mouse.",
            _ => "",
        };
        let separators = self.word_separators_input.clone().map(|i| Input::new(&i).font_family(p.mono_family).into_any_element());
        let mouse = group(
            p,
            vec![
                setting_row(p, "Right-click", right_click_hint, right_click),
                toggle("middle-click-paste", "Middle-click pastes", "", pointer.middle_click_paste, |s, on| s.pointer.middle_click_paste = on, cx),
                setting_row(
                    p,
                    "Word boundaries",
                    "A double-click selects up to these characters. Leave empty for the defaults.",
                    div().w(px(220.)).children(separators).into_any_element(),
                ),
                setting_row(p, "Open links with", link_hint, link_click),
            ],
        );
        let mut clipboard_rows =
            vec![toggle("copy-on-select", "Copy when selecting", "", pointer.copy_on_select, |s, on| s.pointer.copy_on_select = on, cx)];
        // Only Windows: gpui can't put HTML beside the text on the macOS or Linux clipboard.
        if cfg!(windows) {
            clipboard_rows.push(toggle(
                "copy-formatting",
                "Copy colors and styles",
                "Pasting into documents, mail or chat keeps the terminal's look. Plain-text programs get the text.",
                pointer.copy_formatting,
                |s, on| s.pointer.copy_formatting = on,
                cx,
            ));
        }
        clipboard_rows.extend([
            toggle(
                "trim-copied",
                "Trim copied text",
                "Leaves out spaces and blank lines at the start and end.",
                pointer.trim_copied,
                |s, on| s.pointer.trim_copied = on,
                cx,
            ),
            toggle(
                "paste-confirm",
                "Confirm multi-line paste",
                "Each line may run as a command.",
                pointer.confirm_multiline_paste,
                |s, on| s.pointer.confirm_multiline_paste = on,
                cx,
            ),
            toggle(
                "paste-single-line",
                "Paste as one line",
                "Line breaks in pasted text become spaces.",
                pointer.paste_single_line,
                |s, on| s.pointer.paste_single_line = on,
                cx,
            ),
            toggle(
                "bracketed-paste",
                "Bracketed paste",
                "Shells that support it treat a paste as text, so nothing runs until you press Enter.",
                pointer.bracketed_paste,
                |s, on| s.pointer.bracketed_paste = on,
                cx,
            ),
        ]);
        let clipboard = group(p, clipboard_rows);
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Mouse", p, mouse))
            .child(settings_block("Clipboard", p, clipboard))
            .into_any_element()
    }
}
