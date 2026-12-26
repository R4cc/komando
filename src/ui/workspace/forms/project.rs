//! The project form: opening it, saving it, and its panes.

use super::*;
use super::dialog::{FormFrame, form_dialog, form_footer};
use super::jump_hosts::{Hop, read_jump_rows, route_preview, typed_hops};
use super::key_files::{key_file_hint, key_file_row};
use super::port_forwards::{clash_with_hosts, read_forward_rows};
use super::startup_commands::{COMMANDS_HINT, read_command_rows};

impl Workspace {
    // ---- project form -------------------------------------------------------------------

    pub(in crate::ui::workspace) fn open_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_project_form(None, window, cx);
    }

    pub(in crate::ui::workspace) fn open_edit_project(&mut self, project_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_project_form(Some(project_id), window, cx);
    }

    fn open_project_form(&mut self, editing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // One dialog at a time: a Session's open question comes first.
        if self.prompt_open(cx) {
            return;
        }
        let project = editing.as_deref().and_then(|id| self.library.project(id)).cloned();
        let pr = project.clone().unwrap_or_else(|| Project::new("", "blue", "folder"));
        let name = self.form_input("", &pr.name, window, cx);
        let default_user = self.form_input("", pr.default_user.as_deref().unwrap_or(""), window, cx);
        let key_path = self.form_input(key_file_hint(), "", window, cx);
        let commands = pr.startup_commands.iter().map(|c| self.command_row(Some(c), window, cx)).collect();
        let jumps = pr.jump_hosts.iter().map(|j| self.jump_row(Some(j), window, cx)).collect();
        let forwards = pr.port_forwards.iter().map(|f| self.forward_row(Some(f), window, cx)).collect();
        name.update(cx, |f, cx| f.focus(window, cx));
        let icon_query = self.new_icon_query(window, cx);
        let color_hex = self.project_color_input(&pr.color, window, cx);
        self.w.overlay = Some(Overlay::ProjectForm(ProjectForm {
            editing,
            name,
            color: pr.color.clone(),
            color_hex,
            icon: pr.icon.clone(),
            icon_query,
            default_user,
            sign_in: if pr.credential.is_some() { SignIn::Saved } else { SignIn::Ask },
            key_path,
            forward_agent: pr.forward_agent,
            jumps,
            forwards,
            commands,
            highlight: pr.highlight,
            tab: FormTab::General,
            error: None,
            unsaved: Unsaved::default(),
        }));
        if let Some(Overlay::ProjectForm(form)) = &mut self.w.overlay {
            form.opened(cx);
        }
        cx.notify();
    }

    /// The project form's hex color field. A valid color takes effect as it is typed.
    fn project_color_input(&mut self, color: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let field = self.form_input("#RRGGBB", &crate::theme::project_color_hex(color), window, cx);
        let sub = cx.subscribe_entered(&field, window, |this, field, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event
                && let Some(color) = crate::theme::project_color_from_hex(&field.read(cx).value())
                && let Some(form) = this.project_form()
            {
                form.color = color;
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        field
    }

    pub(super) fn submit_project_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.save_project_form(cx);
        self.refresh_session_highlights(cx);
        let result = self.show_failed_tab(result);
        self.finish_form(result, window, cx);
    }

    fn save_project_form(&mut self, cx: &mut Context<Self>) -> Result<(), FormError> {
        let Some(Overlay::ProjectForm(form)) = self.w.overlay.as_ref() else { return Ok(()) };
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let (name, default_user, key_path) = (text(&form.name), text(&form.default_user), text(&form.key_path));
        if name.is_empty() {
            return Err(on_tab(FormTab::General)("Give the project a name.".into()));
        }
        if crate::theme::project_color_from_hex(&text(&form.color_hex)).is_none() {
            return Err(on_tab(FormTab::General)("Type the color as a hex code, such as #3B82F6, or pick one.".into()));
        }
        let jumps = read_jump_rows(&form.jumps, cx).map_err(on_tab(FormTab::JumpHosts))?;
        let port_forwards = read_forward_rows(&form.forwards, &[], cx).map_err(on_tab(FormTab::Forwards))?;
        // Its hosts that open the project's forwards open their own beside them: none may listen
        // on the same port.
        if let Some(project) = form.editing.as_deref().and_then(|id| self.library.project(id)) {
            let hosts: Vec<(&str, &[PortForward])> = self
                .library
                .hosts_of(project)
                .filter(|h| h.use_project_forwards)
                .map(|h| (h.name.as_str(), h.port_forwards.as_slice()))
                .collect();
            clash_with_hosts(&port_forwards, &hosts).map_err(on_tab(FormTab::Forwards))?;
        }
        let startup_commands = read_command_rows(&form.commands, cx).map_err(on_tab(FormTab::Terminal))?;
        let (editing, color, icon, sign_in, highlight, forward_agent) =
            (form.editing.clone(), form.color.clone(), form.icon.clone(), form.sign_in, form.highlight, form.forward_agent);

        let mut project = editing
            .as_deref()
            .and_then(|id| self.library.project(id))
            .cloned()
            .unwrap_or_else(|| Project::new("", "", ""));
        let mut imported = None;
        let old_credential = project.credential.clone();
        project.credential = match sign_in {
            SignIn::Saved => project.credential.clone(),
            SignIn::KeyFile => {
                let id = self.import_key(format!("{name} project key"), &key_path).map_err(on_tab(FormTab::SignIn))?;
                imported = Some(id.clone());
                Some(id)
            }
            SignIn::Ask | SignIn::Project => None,
        };
        project.name = name;
        project.color = color;
        project.icon = icon;
        project.default_user = (!default_user.is_empty()).then_some(default_user);
        project.startup_commands = startup_commands;
        project.port_forwards = port_forwards;
        project.forward_agent = forward_agent;
        project.highlight = highlight;
        let before = std::mem::take(&mut project.jump_hosts);

        let result = self.commit_form(jumps, imported.into_iter().collect(), before, move |library, jumps| {
            project.jump_hosts = jumps;
            match library.projects.iter_mut().find(|pr| pr.id == project.id) {
                Some(existing) => *existing = project,
                None => library.projects.push(project),
            }
        });
        // A project key or password replaced here leaves the Vault once nothing uses it.
        if result.is_ok() {
            self.forget_unused_credentials(old_credential);
        }
        result.map_err(|message| (None, message))
    }

    pub(in crate::ui::workspace) fn render_project_form(&self, form: &ProjectForm, wide: bool, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let editing = form.editing.as_deref().and_then(|id| self.library.project(id));
        let (title, ok_label) = match editing {
            Some(pr) => (format!("Edit {}", pr.name), "Save"),
            None => ("New project".to_string(), "Create project"),
        };
        let color = project_color(&form.color);
        // Its Hosts, to say on each page which of them take the setting and which set their own.
        let hosts: Vec<&Host> = editing.map(|pr| self.library.hosts_of(pr).collect()).unwrap_or_default();
        let pane = match form.tab {
            FormTab::SignIn => self.project_sign_in_pane(form, editing.is_some_and(|pr| pr.credential.is_some()), &hosts, p, cx),
            FormTab::JumpHosts => self.project_jump_pane(form, color, &hosts, p, cx),
            FormTab::Forwards => self.project_forward_pane(form, &hosts, p, cx),
            FormTab::Terminal => self.project_terminal_pane(form, &hosts, p, cx),
            _ => self.project_general_pane(form, color, p, cx),
        };
        let tabs = FormTab::PROJECT.map(|tab| {
            let note = match tab {
                FormTab::JumpHosts => count_note(form.jumps.len()),
                FormTab::Forwards => count_note(form.forwards.len()),
                FormTab::Terminal => count_note(form.commands.len()),
                _ => None,
            };
            (tab, note)
        });
        let subtitle = match (editing, hosts.len()) {
            (None, _) => "No hosts yet".to_string(),
            (Some(_), 0) => "Project with no hosts yet".to_string(),
            (Some(_), n) => format!("Project with {}", crate::ui::widgets::plural(n, "host")),
        };
        let frame = FormFrame {
            id: "pf",
            icon: &form.icon,
            color,
            title,
            subtitle,
            tabs: &tabs,
            current: form.tab,
            project: true,
            width: None,
            action: None,
            fill: false,
        };
        let footer = form_footer("pf", ok_label, form.error.as_deref(), p, cx);
        form_dialog(frame, wide, pane, footer, p, cx, |this, tab| {
            if let Some(form) = this.project_form() {
                form.tab = tab;
            }
        })
    }

    fn project_general_pane(&self, form: &ProjectForm, color: Hsla, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let current = form.color.clone();
        let swatches = div().flex().flex_wrap().gap(px(8.)).children(crate::theme::PROJECT_COLORS.iter().map(|(cname, _)| {
            let cname = cname.to_string();
            let selected = cname == current;
            let c = project_color(&cname);
            div()
                .id(SharedString::from(format!("swatch-{cname}")))
                .role(gpui::Role::RadioButton)
                .aria_label(format!("Project color: {cname}"))
                .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
                .tab_index(0)
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .size(px(26.))
                .rounded_full()
                .p(px(3.))
                .cursor_pointer()
                .border_2()
                .border_color(if selected { c } else { gpui::transparent_black() })
                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                    if let Some(form) = this.project_form() {
                        form.color = cname.clone();
                        form.error = None;
                        let hex = crate::theme::project_color_hex(&cname);
                        form.color_hex.update(cx, |field, cx| field.set_value(hex, window, cx));
                    }
                    cx.notify();
                }))
                .child(div().size_full().rounded_full().bg(c))
        }));
        // On the right: the color as hex, with a dot of it. Typing a code gives the project a
        // color of its own; picking a preset fills it in.
        let custom = !crate::theme::PROJECT_COLORS.iter().any(|(cname, _)| *cname == current);
        let hex_field = div().flex_shrink_0().w(px(124.)).child(
            Input::new(&form.color_hex)
                .font_family(p.mono_family)
                .prefix(
                    div()
                        .size(px(14.))
                        .rounded_full()
                        .bg(color)
                        .border_1()
                        .border_color(p.text.opacity(0.12))
                        .when(custom, |el| el.border_2().border_color(p.text.opacity(0.35))),
                ),
        );
        let swatches = div().flex().items_start().gap(px(16.)).child(swatches.flex_1().min_w_0()).child(hex_field);
        let icons = icon_picker(&form.icon_query, &form.icon, color, p, cx, |this, name| {
            if let Some(form) = this.project_form() {
                form.icon = name;
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(form_field("Name", None, Input::new(&form.name).into_any_element(), p))
            .child(div().flex().flex_col().gap(px(8.)).child(field_label("Color", p)).child(swatches))
            .child(div().pt(px(6.)).flex().flex_col().gap(px(8.)).child(field_label("Icon", p)).child(icons))
            .into_any_element()
    }

    /// Sign-in for the Project's Hosts: its default user and the Project Credential.
    fn project_sign_in_pane(&self, form: &ProjectForm, has_saved: bool, hosts: &[&Host], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        // "Ask", as the host form calls a sign-in without a saved key or password.
        let mut options = vec![("Ask", SignIn::Ask)];
        if has_saved {
            options.push(("Saved", SignIn::Saved));
        }
        options.push(("Key file", SignIn::KeyFile));
        let labels: Vec<(&'static str, bool)> = options.iter().map(|(l, s)| (*l, *s == form.sign_in)).collect();
        let picks: Vec<SignIn> = options.iter().map(|(_, s)| *s).collect();
        let choice = segmented("pf-sign-in", &labels, p, cx, move |this, i, _, cx| {
            if let Some(form) = this.project_form() {
                form.sign_in = picks[i];
                form.error = None;
            }
            cx.notify();
        });
        let hint_for = |sign_in| match sign_in {
            SignIn::Saved => "Its hosts use the key or password saved for the project.",
            SignIn::KeyFile => "The key is copied into the vault, encrypted, and shared by the project's hosts.",
            _ => "Hosts ask for a password when you connect. Komando can save a typed one for each host.",
        };
        let hints: Vec<&str> = options.iter().map(|(_, sign_in)| hint_for(*sign_in)).collect();
        group(
            p,
            vec![
                stacked("User", "Empty: asked when you connect.", p)
                    .child(Input::new(&form.default_user))
                    .children(reach_note(hosts, |h| matches!(h.user, Inherited::Project), p))
                    .into_any_element(),
                stacked_steady("Key or password", hint_for(form.sign_in), &hints, p)
                    .child(div().flex().child(choice))
                    .when(form.sign_in == SignIn::KeyFile, |el| el.child(key_file_row(&form.key_path, "pf", p, cx)))
                    .children(reach_note(hosts, |h| matches!(h.credential, Inherited::Project), p))
                    .into_any_element(),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(switch_row_steady(
                        "Agent forwarding",
                        form.forward_agent,
                        (FORWARD_AGENT_WARNING, "Off: the SSH agent stays on this PC."),
                        switch("pf-forward-agent".into(), "Agent forwarding", form.forward_agent, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| {
                                if let Some(form) = this.project_form() {
                                    form.forward_agent = !form.forward_agent;
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                        p,
                    ))
                    .children(reach_note(hosts, |h| h.forward_agent.is_none(), p))
                    .into_any_element(),
            ],
        )
    }

    fn project_jump_pane(&self, form: &ProjectForm, color: Hsla, hosts: &[&Host], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let hops = typed_hops(&form.jumps, cx);
        let hint = if hops.is_empty() {
            "Its hosts connect directly from this PC, unless they add jump hosts of their own."
        } else {
            "Its hosts are reached through these, left to right, unless a host switches them off. A host can add its own after them."
        };
        let label = if hosts.is_empty() { "Its hosts".to_string() } else { crate::ui::widgets::plural(hosts.len(), "host") };
        let end = Hop { icon: form.icon.clone(), label, note: None };
        let list = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.jump_list("pf", &form.jumps, p, cx))
            .when(!form.jumps.is_empty(), |el| el.children(reach_note(hosts, |h| h.use_project_jump_hosts, p)));
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(route_preview(hops, end, color, hint, p))
            .child(settings_block("Jump hosts", p, list.into_any_element()))
            .into_any_element()
    }

    fn project_terminal_pane(&self, form: &ProjectForm, hosts: &[&Host], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let commands = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.command_list("pf-cmd", &form.commands, p, cx))
            .when(!form.commands.is_empty(), |el| el.children(reach_note(hosts, |h| h.run_project_commands, p)))
            .child(hint_text(COMMANDS_HINT.into(), p));
        let highlight = highlight_row("pf-highlight", form.highlight, HIGHLIGHT_HINT, p, cx, |this| {
            if let Some(form) = this.project_form() {
                form.highlight = !form.highlight;
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Startup commands", p, commands.into_any_element()))
            .child(settings_block("Output", p, group(p, vec![highlight])))
            .into_any_element()
    }
}
