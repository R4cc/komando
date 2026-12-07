//! Settings → Terminal input: the keyboard, the mouse, copy and paste in terminals, and
//! whether programs in them may copy to the clipboard.

use super::*;

impl Workspace {
    pub(super) fn settings_terminal_input(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use crate::model::{LinkClick, PredictiveEcho, RemoteClipboard, RightClick};
        let pointer = &self.settings.pointer;
        // A switch row for one of the pointer settings.
        let toggle = |id: &'static str, label: &'static str, hint: &'static str, on: bool, set: fn(&mut Settings, bool), cx: &mut Context<Self>| {
            setting_row(p, label, hint, Self::setting_switch(id, label, on, p, cx, set, Self::apply_terminal_settings))
        };
        const RIGHT_CLICKS: [(RightClick, &str); 3] =
            [(RightClick::Menu, "Menu"), (RightClick::Paste, "Paste"), (RightClick::CopyOrPaste, "Copy or paste")];
        const LINK_CLICKS: [(LinkClick, &str); 3] =
            [(LinkClick::Ctrl, "Ctrl+click"), (LinkClick::Alt, "Alt+click"), (LinkClick::Click, "Click")];
        const CLIPBOARD_CHOICES: [(RemoteClipboard, &str); 3] =
            [(RemoteClipboard::Ask, "Ask"), (RemoteClipboard::Allow, "Allow"), (RemoteClipboard::Never, "Never")];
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

        let mut keyboard_rows = vec![toggle(
            "windows-selection",
            "Select output with the keyboard",
            "Select output with Shift+arrows and Ctrl+A, as in a text field. Replaces the shell's shortcuts for these keys.",
            self.settings.windows_selection,
            |s, on| s.windows_selection = on,
            cx,
        )];
        const PREDICTIVE_ECHO: [(PredictiveEcho, &str); 3] =
            [(PredictiveEcho::Off, "Off"), (PredictiveEcho::Auto, "Auto"), (PredictiveEcho::Always, "Always")];
        let predictive_echo_hint = match self.settings.predictive_echo {
            PredictiveEcho::Off => "Typing shows once the server echoes it back.",
            PredictiveEcho::Auto => {
                "In SSH and Telnet sessions, typing shows at once, dimmed until the server echoes it back. \
                 Auto does this only while the echo takes 30 ms or longer."
            }
            PredictiveEcho::Always => "In SSH and Telnet sessions, typing shows at once, dimmed until the server echoes it back.",
        };
        keyboard_rows.push(setting_row(
            p,
            "Predictive echo",
            predictive_echo_hint,
            Self::setting_choice(
                "predictive-echo",
                &PREDICTIVE_ECHO,
                self.settings.predictive_echo,
                p,
                cx,
                |s, mode| s.predictive_echo = mode,
                Self::apply_terminal_settings,
            ),
        ));
        if cfg!(target_os = "macos") {
            keyboard_rows.push(toggle(
                "option-as-meta",
                "Use Option as Meta key",
                "Option+B and Option+F move by word in the shell, as Alt does elsewhere. Off, Option types characters such as @ and |.",
                self.settings.option_as_meta,
                |s, on| s.option_as_meta = on,
                cx,
            ));
        }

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

        let mut copy_rows =
            vec![toggle("copy-on-select", "Copy when selecting", "", pointer.copy_on_select, |s, on| s.pointer.copy_on_select = on, cx)];
        // Only Windows: gpui can't put HTML beside the text on the macOS or Linux clipboard.
        if cfg!(windows) {
            copy_rows.push(toggle(
                "copy-formatting",
                "Copy colors and styles",
                "Pasting into documents, mail or chat keeps the terminal's look. Plain-text programs get the text.",
                pointer.copy_formatting,
                |s, on| s.pointer.copy_formatting = on,
                cx,
            ));
        }
        copy_rows.push(toggle(
            "trim-copied",
            "Trim copied text",
            "Leaves out spaces and blank lines at the start and end.",
            pointer.trim_copied,
            |s, on| s.pointer.trim_copied = on,
            cx,
        ));

        // In the order a paste goes through them: joined into one line first, so a joined
        // paste has nothing to ask about.
        let paste = group(
            p,
            vec![
                toggle(
                    "paste-single-line",
                    "Paste as one line",
                    "Line breaks in pasted text become spaces, so it never asks before pasting.",
                    pointer.paste_single_line,
                    |s, on| s.pointer.paste_single_line = on,
                    cx,
                ),
                toggle(
                    "paste-confirm",
                    "Ask before pasting several lines",
                    "Each line may run as a command, so Komando shows it to you first.",
                    pointer.confirm_multiline_paste,
                    |s, on| s.pointer.confirm_multiline_paste = on,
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
            ],
        );

        let clipboard_access = group(
            p,
            vec![setting_row_below(
                p,
                "Programs may copy to the clipboard",
                "When a program such as tmux or vim copies text on a host or a serial device. A host can set its \
                 own in its Terminal settings. Programs in local shells always may.",
                Self::setting_choice(
                    "remote-clipboard",
                    &CLIPBOARD_CHOICES,
                    self.settings.remote_clipboard,
                    p,
                    cx,
                    |s, choice| s.remote_clipboard = choice,
                    |this, cx| {
                        this.save_settings(cx);
                        this.refresh_session_clipboard(cx);
                        cx.notify();
                    },
                ),
            )],
        );

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Keyboard", p, group(p, keyboard_rows)))
            .child(settings_block("Mouse", p, mouse))
            .child(settings_block("Copy", p, group(p, copy_rows)))
            .child(settings_block("Paste", p, paste))
            .child(settings_block("Clipboard access", p, clipboard_access))
            .into_any_element()
    }
}
