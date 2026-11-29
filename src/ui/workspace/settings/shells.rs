//! Settings → Shells: the Local Shells found on this computer and those added by hand.

use super::*;

/// Settings → Local shells: the fields that add a shell, or edit the one named in `editing`.
pub struct ShellEditor {
    pub(super) name: Entity<InputState>,
    pub(super) program: Entity<InputState>,
    pub(super) args: Entity<InputState>,
    pub(super) icon: Option<String>,
    pub(super) icon_query: Entity<InputState>,
    pub(super) editing: Option<String>,
    pub(super) error: Option<String>,
}

impl Workspace {
    // ---- local shells ------------------------------------------------------------------

    /// Change the standalone shells on a copy of the Library and keep it only once it is saved,
    /// so a failed write leaves what is shown matching what is on disk. `false` when it failed.
    fn change_shells(&mut self, change: impl FnOnce(&mut Library), cx: &mut Context<Self>) -> bool {
        let mut library = self.library.clone();
        change(&mut library);
        let saved = self.commit_library(library);
        if let Err(err) = &saved {
            self.show_toast(err.clone(), cx);
        }
        cx.notify();
        saved.is_ok()
    }

    fn toggle_shell_hidden(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_shells(
            |library| {
                if let Some(shell) = library.standalone_shells_mut().iter_mut().find(|s| s.name == name) {
                    shell.hidden = !shell.hidden;
                }
            },
            cx,
        );
    }

    fn remove_shell(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.change_shells(|library| library.standalone_shells_mut().retain(|s| s.name != name), cx) {
            return;
        }
        if self.shell_editor.as_ref().is_some_and(|e| e.editing.as_deref() == Some(name)) {
            self.clear_shell_editor(window, cx);
        }
    }

    fn restore_detected_shells(&mut self, cx: &mut Context<Self>) {
        self.change_shells(Library::restore_detected_shells, cx);
    }

    fn new_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_shell_editor(window, cx);
        self.confirm_remove_shell.clear();
        self.overlay = Some(Overlay::ShellForm);
        if let Some(editor) = &self.shell_editor {
            editor.name.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    /// Open the form with a shell to edit it.
    fn edit_shell(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.library.standalone_shells().into_iter().find(|s| s.name == name) else { return };
        let Some(editor) = self.shell_editor.as_mut() else { return };
        editor.editing = Some(shell.name.clone());
        editor.icon = shell.icon.clone();
        editor.error = None;
        editor.icon_query.update(cx, |f, cx| f.set_value("", window, cx));
        let (n, prog, args) = (editor.name.clone(), editor.program.clone(), editor.args.clone());
        n.update(cx, |f, cx| f.set_value(shell.name.clone(), window, cx));
        prog.update(cx, |f, cx| f.set_value(shell.program.clone(), window, cx));
        args.update(cx, |f, cx| f.set_value(shell.args_line(), window, cx));
        self.overlay = Some(Overlay::ShellForm);
        n.update(cx, |f, cx| f.focus(window, cx));
        cx.notify();
    }

    pub(in crate::ui::workspace) fn clear_shell_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.shell_editor.as_mut() else { return };
        editor.editing = None;
        editor.icon = None;
        editor.icon_query.update(cx, |f, cx| f.set_value("", window, cx));
        editor.error = None;
        for input in [editor.name.clone(), editor.program.clone(), editor.args.clone()] {
            input.update(cx, |f, cx| f.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Add the shell in the form, or save the changes to the one being edited.
    pub(super) fn save_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::ShellForm)) {
            return;
        }
        let Some(editor) = self.shell_editor.as_ref() else { return };
        let name = editor.name.read(cx).value().trim().to_string();
        let program = editor.program.read(cx).value().trim().to_string();
        let args = model::split_args(editor.args.read(cx).value().as_ref());
        let editing = editor.editing.clone();
        let icon = editor.icon.clone();
        let error = if name.is_empty() {
            Some("Give the shell a name.".to_string())
        } else if program.is_empty() {
            Some(if cfg!(windows) {
                "Enter the program to start, such as wsl.exe or the path to bash.exe.".to_string()
            } else {
                "Enter the program to start, such as bash or the path to one.".to_string()
            })
        } else if self.library.standalone_shells().iter().any(|s| s.name == name && Some(&s.name) != editing.as_ref()) {
            Some(format!("There is already a shell called {name}."))
        } else {
            None
        };
        if let Some(error) = error {
            if let Some(editor) = self.shell_editor.as_mut() {
                editor.error = Some(error);
            }
            cx.notify();
            return;
        }
        let mut library = self.library.clone();
        let shells = library.standalone_shells_mut();
        match editing.as_ref().and_then(|old| shells.iter_mut().find(|s| s.name == *old)) {
            Some(shell) => {
                shell.name = name.clone();
                shell.program = program;
                shell.args = args;
                shell.icon = icon.clone();
            }
            None => shells.push(LocalShell { name: name.clone(), program, args, icon, hidden: false }),
        }
        // Nothing changes, and the form stays open with what was typed, until it is on disk.
        if let Err(err) = self.commit_library(library) {
            if let Some(editor) = self.shell_editor.as_mut() {
                editor.error = Some(err);
            }
            cx.notify();
            return;
        }
        let saved = self.library.standalone_shells().into_iter().find(|s| s.name == name);
        // Open Sessions follow the change: they stay under the shell, and reconnect with it.
        if let (Some(old), Some(saved)) = (editing, saved) {
            let (old_key, new_key) = (ItemKey::Shell { project: None, name: old }, ItemKey::Shell { project: None, name });
            self.sessions.move_item(&old_key, &new_key, &saved.name, Some(SessionKind::Local { shell: saved.clone() }));
            if self.collapsed_items.remove(&old_key) {
                self.collapsed_items.insert(new_key);
            }
        }
        self.close_overlay(window, cx);
    }

    fn browse_shell_program(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use program".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(editor) = this.shell_editor.as_ref() else { return };
                let (program, name) = (editor.program.clone(), editor.name.clone());
                program.update(cx, |f, cx| f.set_value(path.display().to_string(), window, cx));
                // Suggest a name from the file when there is none yet.
                if name.read(cx).value().trim().is_empty()
                    && let Some(stem) = path.file_stem()
                {
                    name.update(cx, |f, cx| f.set_value(stem.to_string_lossy().to_string(), window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn settings_shells(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let shells = self.library.standalone_shells();
        let shown = shells.iter().filter(|s| !s.hidden).count();
        let mut list = div().flex().flex_col().gap(px(2.)).p(px(6.));
        if shells.is_empty() {
            list = list.child(
                div()
                    .p(px(16.))
                    .text_size(px(13.))
                    .text_color(p.text_faint)
                    .child("No local shells. Add a local shell, or restore the ones found on this PC."),
            );
        }
        let editing = self.shell_editor.as_ref().and_then(|e| e.editing.clone());
        for shell in &shells {
            let name = shell.name.clone();
            let (n_toggle, n_edit, n_remove, n_confirm) = (name.clone(), name.clone(), name.clone(), name.clone());
            let confirming = self.confirm_remove_shell.armed_for(&name);
            let icon = crate::icons::shell_icon(shell);
            let command = format!("{} {}", shell.program, shell.args_line()).trim().to_string();
            let open = self.sessions_of(&ItemKey::Shell { project: None, name: name.clone() }).count();
            let detail = match open {
                0 => command,
                1 => format!("{command} · 1 session open"),
                n => format!("{command} · {n} sessions open"),
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("shell-{name}")))
                    .min_h(px(52.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .rounded(p.corner(8.))
                    .when(editing.as_deref() == Some(name.as_str()), |el| el.bg(p.active))
                    .child(div().when(shell.hidden, |el| el.opacity(0.5)).child(icon_el(icon, 18., shell_icon_color(icon, p))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if shell.hidden { p.text_muted } else { p.text })
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(p.text_faint).truncate().child(detail)),
                    )
                    .child(
                        icon_button(SharedString::from(format!("shell-edit-{name}")), "pencil", p)
                            .aria_label(format!("Edit shell: {name}"))
                            .tooltip(|window, cx| Tooltip::new("Edit").build(window, cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.confirm_remove_shell.clear();
                                this.edit_shell(&n_edit, window, cx);
                            })),
                    )
                    // Removing takes a second click, like deleting a highlight set.
                    .child(if confirming {
                        button(SharedString::from(format!("shell-remove-{name}")), "Remove", ButtonKind::Danger, p)
                            .h(px(28.))
                            .w(px(84.))
                            .justify_center()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if this.confirm_remove_shell.confirm() {
                                    this.remove_shell(&n_confirm, window, cx);
                                }
                            }))
                            .into_any_element()
                    } else {
                        icon_button(SharedString::from(format!("shell-remove-{name}")), "trash", p)
                            .aria_label(format!("Remove shell: {name}"))
                            .tooltip(|window, cx| Tooltip::new("Remove").build(window, cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.confirm_remove_shell.arm(n_remove.clone());
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("shell-show-{name}")))
                            .tooltip(|window, cx| Tooltip::new("Show in sidebar").build(window, cx))
                            .child(
                                switch(SharedString::from(format!("shell-toggle-{name}")), format!("Show {name} in the sidebar"), !shell.hidden, p)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.confirm_remove_shell.clear();
                                        this.toggle_shell_hidden(&n_toggle, cx);
                                    })),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(p.text_faint)
                            .child(format!("{shown} of {} shown in the sidebar. A hidden shell is still found by search.", shells.len())),
                    )
                    .child(
                        button("shells-add", "Add local shell", ButtonKind::Primary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_shell(window, cx))),
                    )
                    .child(
                        button("shells-restore", "Restore detected shells", ButtonKind::Secondary, p)
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restore_detected_shells(cx))),
                    ),
            )
            .child(div().rounded(p.corner(12.)).border_1().border_color(p.border).bg(p.background).child(list))
            .into_any_element()
    }

    pub(in crate::ui::workspace) fn render_shell_form(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = self.shell_editor.as_ref() else {
            return div().into_any_element();
        };
        let title = if editor.editing.is_some() { "Edit local shell" } else { "Add local shell" };
        let program_field = div()
            .flex()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(Input::new(&editor.program)))
            .child(
                button("shell-browse", "Browse…", ButtonKind::Secondary, p)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.browse_shell_program(window, cx))),
            )
            .into_any_element();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(form_field("Name", None, Input::new(&editor.name).into_any_element(), p))
            .child(form_field("Program", Some(if cfg!(windows) { "A program on the PATH, such as wsl.exe, or the full path to one." } else { "A program on the PATH, such as bash, or the full path to one." }), program_field, p))
            .child(form_field("Arguments", Some("Optional. Put an argument with spaces in double quotes."), Input::new(&editor.args).into_any_element(), p))
            .child(form_field(
                "Icon",
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(button("shell-icon-auto", "Automatic", if editor.icon.is_none() { ButtonKind::Secondary } else { ButtonKind::Ghost }, p).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(editor) = this.shell_editor.as_mut() {
                                editor.icon = None;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(icon_picker(&editor.icon_query, editor.icon.as_deref().unwrap_or(""), p.brand, p, cx, |this, icon| {
                        if let Some(editor) = this.shell_editor.as_mut() {
                            editor.icon = Some(icon);
                        }
                    }))
                    .into_any_element(),
                p,
            ))
            .into_any_element();
        div()
            .id("shell-form-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .tab_group()
            .w(px(560.))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().p(px(24.)).pr(px(52.)).flex_shrink_0().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
            .child(div().id("shell-form-body").flex_1().min_h_0().overflow_y_scroll().px(px(24.)).pb(px(22.)).child(body))
            .child(
                div()
                    .p(px(16.))
                    .border_t_1()
                    .border_color(p.border)
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .when_some(editor.error.clone(), |el, error| el.child(super::super::forms::form_error(error, p)))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                button("shell-cancel", "Cancel", ButtonKind::Ghost, p)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_overlay(window, cx))),
                            )
                            .child(
                                button("shell-save", if editor.editing.is_some() { "Save" } else { "Add shell" }, ButtonKind::Primary, p)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.save_shell(window, cx))),
                            ),
                    ),
            )
            .into_any_element()
    }
}
