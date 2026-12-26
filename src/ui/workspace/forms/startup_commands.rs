//! Startup Command rows, shared by both forms.

use super::*;

/// One Startup Command in a form's list: what it waits for (optional) and what it types.
pub(in crate::ui::workspace) struct CommandRow {
    /// Tells rows apart in element ids while rows are added and removed.
    pub(super) key: usize,
    pub(super) wait_for: Entity<InputState>,
    pub(super) command: Entity<InputState>,
}

/// The Startup Commands of a form's rows. Empty rows are skipped; a row that waits for a
/// password question is refused, since its command would be a password saved unencrypted.
pub(super) fn read_command_rows(rows: &[CommandRow], cx: &App) -> Result<Vec<StartupCommand>, String> {
    let mut commands = vec![];
    for (i, row) in rows.iter().enumerate() {
        let wait_for = row.wait_for.read(cx).value().to_string();
        let command = row.command.read(cx).value().trim().to_string();
        let wait_for = (!wait_for.trim().is_empty()).then_some(wait_for);
        let n = i + 1;
        let step = match (wait_for, command.is_empty()) {
            (None, true) => continue,
            (Some(_), true) => return Err(format!("Type the command to run in startup command {n}, or remove it.")),
            (wait_for, false) => StartupCommand { wait_for, command },
        };
        if step.answers_password() {
            return Err(format!(
                "Startup command {n} answers a password question. Startup commands are saved unencrypted, so they \
                 can't hold passwords: Komando stops at the question for you to type it, or save the host's password \
                 in the vault instead."
            ));
        }
        commands.push(step);
    }
    Ok(commands)
}

/// Below a form's Startup Commands: when each is typed.
pub(super) const COMMANDS_HINT: &str = "Typed into the shell in turn, as if you typed them: each once the shell is quiet, or once \
    the text in \"Wait for\" appears after the previous command. Komando stops at password questions for you to answer.";

/// The Project's Startup Commands, shown read-only in the host form.
pub(super) fn commands_preview(commands: &[String], p: AppPalette) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(8.))
        .rounded(p.corner(8.))
        .bg(p.hover)
        .flex()
        .flex_col()
        .gap(px(2.))
        .font_family(p.mono_family)
        .text_size(px(12.))
        .text_color(p.text_muted)
        .children(commands.iter().map(|c| div().truncate().child(c.clone())))
        .into_any_element()
}

impl Workspace {
    // ---- startup command list (both forms) -----------------------------------------------

    /// A form row for a Startup Command, empty or filled from a saved one.
    pub(super) fn command_row(&mut self, command: Option<&StartupCommand>, window: &mut Window, cx: &mut Context<Self>) -> CommandRow {
        let wait_for = self.form_input("shell ready", command.and_then(|c| c.wait_for.as_deref()).unwrap_or(""), window, cx);
        let command = self.form_input("command", command.map_or("", |c| c.command.as_str()), window, cx);
        self.next_jump_row += 1;
        CommandRow { key: self.next_jump_row, wait_for, command }
    }

    fn add_command_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.command_row(None, window, cx);
        let command = row.command.clone();
        if let Some(rows) = self.shared_form().map(|f| f.commands) {
            rows.push(row);
            command.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    /// Take the row with `key` out. A complaint about it, or one that counts the rows, goes too.
    pub(super) fn remove_command_row(&mut self, key: usize) {
        if let Some(form) = self.shared_form() {
            form.commands.retain(|r| r.key != key);
            *form.error = None;
        }
    }

    /// Move the row with `key` one up (or down), if there is room.
    fn move_command_row(&mut self, key: usize, up: bool, cx: &mut Context<Self>) {
        if let Some(form) = self.shared_form()
            && let Some(i) = form.commands.iter().position(|r| r.key == key)
        {
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < form.commands.len()) };
            if let Some(j) = j {
                form.commands.swap(i, j);
                // It names a row by its number, which has changed.
                *form.error = None;
            }
        }
        cx.notify();
    }

    /// The Startup Commands of a form, one row each (what it waits for, then the command),
    /// with a button to add another.
    pub(super) fn command_list(&self, prefix: &'static str, rows: &[CommandRow], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let wait_width = 140.;
        let column_label = |text: &'static str| div().text_size(px(11.5)).text_color(p.text_faint).child(text);
        let actions_width = 84.;
        let header = div()
            .flex()
            .gap(px(8.))
            .pl(px(22.))
            .child(column_label("Wait for").w(px(wait_width)).flex_shrink_0())
            .child(column_label("Command").flex_1().min_w_0())
            .child(div().w(px(actions_width)).flex_shrink_0());
        let count = rows.len();
        let rows = rows.iter().enumerate().map(|(i, row)| {
            let key = row.key;
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(14.)).flex_shrink_0().text_size(px(12.)).text_color(p.text_faint).child(format!("{}", i + 1)))
                .child(div().w(px(wait_width)).flex_shrink_0().child(Input::new(&row.wait_for)))
                .child(div().flex_1().min_w_0().child(Input::new(&row.command)))
                .child(
                    div()
                        .w(px(actions_width))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            icon_button_sized((prefix, key * 3), "arrow-up", format!("Move startup command {} up", i + 1), IconButtonSize::Regular, i > 0, p)
                                .when(i > 0, |el| el.tooltip(|window, cx| Tooltip::new("Move up").build(window, cx)))
                                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| this.move_command_row(key, true, cx))),
                        )
                        .child(
                            icon_button_sized((prefix, key * 3 + 1), "arrow-down", format!("Move startup command {} down", i + 1), IconButtonSize::Regular, i + 1 < count, p)
                                .when(i + 1 < count, |el| el.tooltip(|window, cx| Tooltip::new("Move down").build(window, cx)))
                                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| this.move_command_row(key, false, cx))),
                        )
                        .child(
                            icon_button((prefix, key * 3 + 2), "x", p)
                                .aria_label(format!("Remove startup command {}", i + 1))
                                .tooltip(|window, cx| Tooltip::new("Remove startup command").build(window, cx))
                                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                                    this.remove_command_row(key);
                                    cx.notify();
                                })),
                        ),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(count > 0, |el| el.child(header).children(rows))
            .child(
                div().flex().child(
                    icon_text_button((prefix, 0usize), "plus", "Add command", ButtonKind::Ghost, p)
                        .px(px(10.))
                        .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.add_command_row(window, cx))),
                ),
            )
            .into_any_element()
    }
}
