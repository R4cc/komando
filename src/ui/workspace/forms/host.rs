//! The host form: opening it, saving it, and its panes.

use super::*;
use super::dialog::{FormFrame, form_dialog, form_footer, form_header, single_dialog};
use super::jump_hosts::{Hop, read_jump_rows, route_preview, typed_hops};
use super::key_files::{key_file_hint, key_file_row};
use super::port_forwards::read_forward_rows;
use super::ftp_server::read_ftp_row;
use super::remote_desktops::{add_form_session, first_invalid_session, read_desktop_row, telnet_port};
use super::startup_commands::{COMMANDS_HINT, commands_preview, read_command_rows};

/// Why a Host can't be saved offering nothing.
const NO_SESSION: &str = "Switch on at least one session: the terminal, files, Telnet, FTP or a remote desktop.";

/// The project for a Host added from the start screen or the welcome tour, by its place: made for
/// the first one, and the same one after that (the tour can be taken again, and another window may
/// have added the first).
fn first_project(projects: &mut Vec<Project>) -> usize {
    projects.iter().position(|p| p.name == FIRST_PROJECT_NAME).unwrap_or_else(|| {
        projects.push(Project::new(FIRST_PROJECT_NAME, FIRST_PROJECT_COLOR, "folder"));
        projects.len() - 1
    })
}

impl Workspace {
    // ---- host form ----------------------------------------------------------------------

    pub(in crate::ui::workspace) fn open_new_host(&mut self, project_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_host_form(project_id, None, window, cx);
    }

    pub(in crate::ui::workspace) fn open_edit_host(&mut self, project_id: String, host_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_host_form(project_id, Some(host_id), window, cx);
    }

    /// Set up a kind of Session the Host doesn't offer yet, without changing the Host until
    /// the form is saved: a Remote Desktop's settings on their own, or the host form's
    /// Sessions page with its terminal, files, Telnet or FTP switched on.
    pub(in crate::ui::workspace) fn set_up_session(&mut self, project_id: String, host_id: String, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) || self.library.host(&host_id).is_none() {
            return;
        }
        self.open_edit_host(project_id, host_id, window, cx);
        if let Some(form) = self.host_form() {
            match protocol {
                desktop if desktop.is_desktop() => {
                    form.desktop_setup = Some(desktop);
                    if let Some(row) = form.desktops.iter_mut().find(|row| row.protocol == desktop) {
                        row.on = true;
                        row.password.update(cx, |field, cx| field.focus(window, cx));
                    }
                }
                // Added to the Sessions page's list, switched on and picked, its settings beside it.
                other => add_form_session(form, other),
            }
            if !protocol.is_desktop() {
                form.tab = FormTab::Sessions;
            }
            // Switched on by the menu, not by the user: closing the form as it is loses nothing.
            form.opened(cx);
        }
        if !protocol.is_desktop() {
            self.focus_form_page(window, cx);
        }
        cx.notify();
    }

    /// The host form at its Sessions page, as it is: from the title bar's + menu.
    pub(in crate::ui::workspace) fn edit_host_sessions(&mut self, project_id: String, host_id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) || self.library.host(&host_id).is_none() {
            return;
        }
        self.open_edit_host(project_id, host_id, window, cx);
        if let Some(form) = self.host_form() {
            form.tab = FormTab::Sessions;
        }
        self.focus_form_page(window, cx);
        cx.notify();
    }

    /// The form opened on a page other than General: its Name field, focused as it opened, isn't
    /// drawn there. The keyboard goes to the window instead, so Escape still cancels.
    fn focus_form_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.w.focus, cx);
    }

    /// Copy a Host below itself in the Project it was picked from, then open the copy's form
    /// so its name and address can be changed.
    pub(in crate::ui::workspace) fn duplicate_host(&mut self, project_id: String, host_id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt_open(cx) {
            return;
        }
        let mut library = self.library.clone();
        let Some(copy) = library.duplicate_host(&project_id, &host_id) else { return };
        match self.commit_library(library) {
            Ok(()) => self.open_edit_host(project_id, copy, window, cx),
            Err(err) => self.show_toast(format!("Couldn't duplicate: {err:#}"), cx),
        }
        cx.notify();
    }

    fn open_host_form(&mut self, project_id: String, editing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // One dialog at a time: a Session's open question comes first.
        if self.prompt_open(cx) {
            return;
        }
        let host = editing.as_deref().and_then(|id| self.library.host(id)).cloned();
        let h = host.clone().unwrap_or_else(|| Host::new("", ""));
        let port = if h.port == 22 { String::new() } else { h.port.to_string() };
        let name = self.form_input("", &h.name, window, cx);
        let address = self.form_input("host name or IP", &h.address, window, cx);
        let port = self.form_input("22", &port, window, cx);
        let telnet_port = if h.telnet_port == Protocol::Telnet.default_port() { String::new() } else { h.telnet_port.to_string() };
        let telnet_port = self.form_input("23", &telnet_port, window, cx);
        let user = self.form_input("", h.user.own().map_or("", |u| u.as_str()), window, cx);
        let key_path = self.form_input(key_file_hint(), "", window, cx);
        let commands = h.startup_commands.iter().map(|c| self.command_row(Some(c), window, cx)).collect();
        let jumps = h.jump_hosts.iter().map(|j| self.jump_row(Some(j), window, cx)).collect();
        let forwards = h.port_forwards.iter().map(|f| self.forward_row(Some(f), window, cx)).collect();
        name.update(cx, |f, cx| f.focus(window, cx));
        let sign_in = match h.credential {
            Inherited::Project => SignIn::Project,
            Inherited::Own(_) => SignIn::Saved,
            Inherited::Off => SignIn::Ask,
        };
        let (agent, agent_key) = match &h.agent {
            AgentUse::Any => (AgentChoice::Any, None),
            AgentUse::Key(fingerprint) => (AgentChoice::One, Some(fingerprint.clone())),
            AgentUse::Off => (AgentChoice::Off, None),
        };
        let forward_agent = match h.forward_agent {
            None => Source::Project,
            Some(true) => Source::Own,
            Some(false) => Source::Off,
        };
        let icon_query = self.new_icon_query(window, cx);
        let ftp = self.ftp_row(h.ftp, &h.ftp_server, window, cx);
        let desktops = [Protocol::Rdp, Protocol::Vnc].map(|protocol| {
            let mut row = self.desktop_row(protocol, h.desktop(protocol), window, cx);
            // On only once it is set up: a desktop switched on by default but never set up
            // would otherwise be saved with default settings and become a tab.
            row.on = h.offers(protocol);
            row
        });
        self.w.overlay = Some(Overlay::HostForm(HostForm {
            project_id,
            editing,
            name,
            address,
            port,
            user,
            key_path,
            commands,
            user_source: Source::of(&h.user),
            sign_in,
            agent,
            agent_key,
            agent_keys: None,
            forward_agent,
            use_project_jumps: h.use_project_jump_hosts,
            jumps,
            use_project_forwards: h.use_project_forwards,
            forwards,
            run_project_commands: h.run_project_commands,
            highlight: h.highlight,
            clipboard: h.clipboard,
            terminal: h.terminal,
            files: h.files,
            telnet: h.telnet,
            telnet_port,
            ftp,
            desktops,
            desktop_setup: None,
            opens: h.opens_with(),
            listed: h.sessions(),
            session: h.opens_with(),
            icon: h.icon.unwrap_or_else(|| "server".into()),
            icon_query,
            tab: FormTab::General,
            error: None,
            unsaved: Unsaved::default(),
        }));
        if let Some(Overlay::HostForm(form)) = &mut self.w.overlay {
            form.opened(cx);
        }
        self.list_agent_keys(cx);
        cx.notify();
    }

    /// Ask the SSH Agent for its keys, for the host form's "One key".
    fn list_agent_keys(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = Agent::from_setting(&self.settings.ssh_agent) else {
            if let Some(form) = self.host_form() {
                form.agent_keys = Some(Ok(vec![]));
            }
            return;
        };
        let listing = crate::session::ssh::runtime().spawn(async move { agent.keys().await });
        // The form is in this window, whichever window is in use when the agent answers.
        let here = self.w.id;
        cx.spawn(async move |this, cx| {
            let keys = match listing.await {
                Ok(Ok(keys)) => Ok(keys),
                Ok(Err(err)) => Err(format!("{err:#}")),
                Err(err) => Err(format!("Couldn't ask the SSH agent: {err}")),
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(Some(Overlay::HostForm(form))) = this.state_of(here).map(|state| state.overlay.as_mut()) {
                    form.agent_keys = Some(keys);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn submit_host_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.save_host_form(cx);
        // A Session's setting at fault: that Session is picked, so the setting is in sight.
        if let Err((Some(FormTab::Sessions), _)) = &result
            && let Some(Overlay::HostForm(form)) = self.w.overlay.as_mut()
            && let Some(bad) = first_invalid_session(form, cx)
        {
            form.session = bad;
        }
        self.refresh_session_highlights(cx);
        let result = self.show_failed_tab(result);
        self.finish_form(result, window, cx);
    }

    fn save_host_form(&mut self, cx: &mut Context<Self>) -> Result<(), FormError> {
        let Some(Overlay::HostForm(form)) = self.w.overlay.as_ref() else { return Ok(()) };
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let (name, address, port, user, key_path) =
            (text(&form.name), text(&form.address), text(&form.port), text(&form.user), text(&form.key_path));
        if name.is_empty() || address.is_empty() {
            return Err(on_tab(FormTab::General)("Give the host a name and an address.".into()));
        }
        let Some(port) = parse_port(&port) else { return Err(on_tab(FormTab::General)("The port is a number from 1 to 65535.".into())) };
        let user = match form.user_source {
            Source::Project => Inherited::Project,
            Source::Off => Inherited::Off,
            Source::Own if user.is_empty() => return Err(on_tab(FormTab::SignIn)("Type a user name, or take the project's.".into())),
            Source::Own => Inherited::Own(user),
        };
        let agent = match (form.agent, &form.agent_key) {
            (AgentChoice::Any, _) => AgentUse::Any,
            (AgentChoice::Off, _) => AgentUse::Off,
            (AgentChoice::One, Some(fingerprint)) => AgentUse::Key(fingerprint.clone()),
            (AgentChoice::One, None) => {
                return Err(on_tab(FormTab::SignIn)("Pick one of the SSH agent's keys, or let the host offer any of them.".into()));
            }
        };
        let forward_agent = match form.forward_agent {
            Source::Project => None,
            Source::Own => Some(true),
            Source::Off => Some(false),
        };
        let jumps = read_jump_rows(&form.jumps, cx).map_err(on_tab(FormTab::JumpHosts))?;
        let use_project_jumps = form.use_project_jumps;
        let use_project_forwards = form.use_project_forwards;
        let project_forwards = match self.library.project(&form.project_id) {
            Some(project) if use_project_forwards => project.port_forwards.clone(),
            _ => vec![],
        };
        let port_forwards = read_forward_rows(&form.forwards, &project_forwards, cx).map_err(on_tab(FormTab::Forwards))?;
        let startup_commands = read_command_rows(&form.commands, cx).map_err(on_tab(FormTab::Terminal))?;
        let (project_id, editing, sign_in, run_project_commands, icon, highlight, clipboard) = (
            form.project_id.clone(),
            form.editing.clone(),
            form.sign_in,
            form.run_project_commands,
            form.icon.clone(),
            form.highlight,
            form.clipboard,
        );
        let desktop_entries =
            form.desktops.iter().map(|row| read_desktop_row(row, cx)).collect::<Result<Vec<_>, _>>().map_err(on_tab(FormTab::Sessions))?;
        // Switched off, its settings are kept as they were: they aren't used.
        let ftp_entry = if form.ftp.on { Some(read_ftp_row(&form.ftp, cx).map_err(on_tab(FormTab::Sessions))?) } else { None };
        let ftp_forgotten = form.ftp.forget_saved;
        if !form.terminal && !form.files && !form.telnet && !form.ftp.on && form.desktops.iter().all(|row| !row.on) {
            return Err(on_tab(FormTab::Sessions)(NO_SESSION.into()));
        }
        // Switched off, a port that can't be read is left as it was: it isn't used.
        let telnet_port = telnet_port(form, cx);
        if form.telnet && telnet_port.is_none() {
            return Err(on_tab(FormTab::Sessions)("The Telnet port is a number from 1 to 65535.".into()));
        }
        let (terminal, files, telnet, ftp) = (form.terminal, form.files, form.telnet, form.ftp.on);
        let opens = form.opens;
        let desktop_setup = form.desktop_setup;
        let desktop_enabled = form.desktops.each_ref().map(|row| row.on);

        let mut host = editing.as_deref().and_then(|id| self.library.host(id)).cloned().unwrap_or_else(|| Host::new("", ""));
        let mut imported = None;
        // A sign-in key or password replaced here leaves the Vault once nothing uses it.
        let old_credential = host.credential.own().cloned();
        host.credential = match sign_in {
            SignIn::Project => Inherited::Project,
            SignIn::Saved => host.credential.clone(),
            SignIn::Ask => Inherited::Off,
            SignIn::KeyFile => {
                let id = self.import_key(format!("{name} key"), &key_path).map_err(on_tab(FormTab::SignIn))?;
                imported = Some(id.clone());
                Inherited::Own(id)
            }
        };
        host.name = name;
        host.address = address;
        host.port = port;
        host.user = user;
        host.agent = agent;
        host.forward_agent = forward_agent;
        host.use_project_jump_hosts = use_project_jumps;
        host.use_project_forwards = use_project_forwards;
        host.port_forwards = port_forwards;
        host.startup_commands = startup_commands;
        host.run_project_commands = run_project_commands;
        host.highlight = highlight;
        host.clipboard = clipboard;
        host.icon = Some(icon);
        host.terminal = terminal;
        host.files = files;
        host.telnet = telnet;
        if let Some(port) = telnet_port {
            host.telnet_port = port;
        }
        let mut imported: Vec<CredentialId> = imported.into_iter().collect();
        // An FTP password replaced or forgotten leaves the Vault once nothing uses it.
        let old_ftp_credential = host.ftp_server.credential.clone();
        host.ftp = ftp;
        if let Some((mut server, new_password)) = ftp_entry {
            if let Some(password) = new_password {
                let user = server.user.as_ref().map(|u| format!("{u}@")).unwrap_or_default();
                let label = format!("{user}{} (FTP)", host.name);
                let locked = "Unlock the vault to save the FTP password.";
                let id = self.add_password(label, password, locked, &mut imported).map_err(on_tab(FormTab::Sessions))?;
                server.credential = Some(id);
            }
            host.ftp_server = server;
        } else if ftp_forgotten {
            host.ftp_server.credential = None;
        }
        // Desktop passwords that are replaced or forgotten leave the Vault once nothing uses them.
        let old_desktop_credentials: Vec<CredentialId> =
            [&host.rdp, &host.vnc].into_iter().flatten().filter_map(|d| d.credential.clone()).collect();
        for (protocol, entry) in [Protocol::Rdp, Protocol::Vnc].into_iter().zip(desktop_entries) {
            // A protocol's setup dialog must not configure or disable the other desktop.
            if desktop_setup.is_some_and(|selected| selected != protocol) {
                continue;
            }
            match protocol {
                Protocol::Rdp => host.rdp_enabled = desktop_enabled[0],
                _ => host.vnc_enabled = desktop_enabled[1],
            }
            let desktop = match entry {
                // Switched off: hidden from the menus, as the menu's own opt-out does. Its port,
                // account and saved password stay for switching it back on.
                None => continue,
                Some((mut desktop, new_password)) => {
                    if let Some(password) = new_password {
                        let label = format!("{} ({})", host.name, protocol.label());
                        let locked = "Unlock the vault to save the remote desktop's password.";
                        let id = self.add_password(label, password, locked, &mut imported).map_err(on_tab(FormTab::Sessions))?;
                        desktop.credential = Some(id);
                    }
                    Some(desktop)
                }
            };
            match protocol {
                Protocol::Rdp => host.rdp = desktop,
                _ => host.vnc = desktop,
            }
        }
        // Take the form's choice, then check it against the Sessions just saved: `opens_with`
        // falls back to the first one offered when that one is switched off.
        host.opens = opens;
        host.opens = host.opens_with();
        // Setting up one desktop leaves the others as they were, which may be nothing at all.
        if host.sessions().is_empty() {
            return Err(on_tab(FormTab::Sessions)(NO_SESSION.into()));
        }
        let before = std::mem::take(&mut host.jump_hosts);

        let result = self.commit_form(jumps, imported, before, move |library, jumps| {
            host.jump_hosts = jumps;
            match library.hosts.iter_mut().find(|h| h.id == host.id) {
                Some(existing) => *existing = host,
                None => {
                    let index = library.projects.iter().position(|p| p.id == project_id);
                    let index = index.unwrap_or_else(|| first_project(&mut library.projects));
                    library.projects[index].hosts.push(host.id.clone());
                    library.hosts.push(host);
                }
            }
        });
        if result.is_ok() {
            self.forget_unused_credentials(old_desktop_credentials.into_iter().chain(old_credential).chain(old_ftp_credential));
        }
        result.map_err(|message| (None, message))
    }

    /// `width`: the form's width while the window is wide enough for its rail's labels.
    pub(in crate::ui::workspace) fn render_host_form(&self, form: &HostForm, wide: bool, width: f32, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let project = self.library.project(&form.project_id);
        // No project yet (the first connection, from the start screen): the host goes into a
        // new one, created when it is saved.
        let project_name = project.map(|pr| pr.name.clone()).unwrap_or_else(|| FIRST_PROJECT_NAME.into());
        let color = project_color(project.map(|pr| pr.color.as_str()).unwrap_or(FIRST_PROJECT_COLOR));
        let host = form.editing.as_deref().and_then(|id| self.library.host(id));
        if let Some((index, row)) = form.desktop_setup.and_then(|protocol| form.desktops.iter().enumerate().find(|(_, row)| row.protocol == protocol)) {
            let host_name = host.map(|h| h.name.as_str()).unwrap_or("");
            return single_dialog(
                "host-setup",
                "Remote desktop",
                form_header(
                    badge("monitor", color, 34.).into_any_element(),
                    format!("Set up {}", row.protocol.label()),
                    format!("{host_name} · {project_name}"),
                    p,
                ),
                group(p, vec![self.desktop_settings(index, row, p, cx)]),
                form_footer("hf", "Save", form.error.as_deref(), p, cx),
            );
        }
        let title = match host {
            Some(h) => format!("Edit {}", h.name),
            None => "Add host".to_string(),
        };
        let pane = match form.tab {
            FormTab::General => self.host_general_pane(form, color, p, cx),
            FormTab::SignIn => self.host_sign_in_pane(form, host, project, p, cx),
            FormTab::JumpHosts => self.host_jump_pane(form, project, color, p, cx),
            FormTab::Forwards => self.host_forward_pane(form, project, p, cx),
            FormTab::Terminal => self.host_terminal_pane(form, project, p, cx),
            FormTab::Sessions => self.host_sessions_pane(form, project, wide, p, cx),
        };
        // The rail says what each page holds, so it is found without opening every page.
        let project_jumps = if form.use_project_jumps { project.map_or(0, |pr| pr.jump_hosts.len()) } else { 0 };
        let project_commands = if form.run_project_commands { project.map_or(0, |pr| pr.startup_commands.len()) } else { 0 };
        let project_forwards = if form.use_project_forwards { project.map_or(0, |pr| pr.port_forwards.len()) } else { 0 };
        let sessions =
            usize::from(form.terminal)
                + usize::from(form.files)
                + usize::from(form.telnet)
                + usize::from(form.ftp.on)
                + form.desktops.iter().filter(|row| row.on).count();
        let tabs = FormTab::HOST.map(|tab| {
            let note = match tab {
                FormTab::JumpHosts => count_note(project_jumps + form.jumps.len()),
                FormTab::Forwards => count_note(project_forwards + form.forwards.len()),
                FormTab::Terminal => count_note(project_commands + form.commands.len()),
                FormTab::Sessions => count_note(sessions),
                _ => None,
            };
            (tab, note)
        });
        let frame = FormFrame {
            id: "hf",
            icon: &form.icon,
            color,
            title,
            subtitle: format!("Host in {project_name}"),
            tabs: &tabs,
            current: form.tab,
            project: false,
            width: Some(width),
            action: (form.tab == FormTab::Sessions).then(|| self.add_session_button(form, p, cx)),
            fill: form.tab == FormTab::Sessions,
        };
        let ok_label = if form.editing.is_some() { "Save" } else { "Add host" };
        let footer = form_footer("hf", ok_label, form.error.as_deref(), p, cx);
        form_dialog(frame, wide, pane, footer, p, cx, |this, tab| {
            if let Some(form) = this.host_form() {
                form.tab = tab;
            }
        })
    }

    fn host_general_pane(&self, form: &HostForm, color: Hsla, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let icons = icon_picker(&form.icon_query, &form.icon, color, p, cx, |this, name| {
            if let Some(form) = this.host_form() {
                form.icon = name;
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(form_field("Name", None, Input::new(&form.name).into_any_element(), p))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(form_field("Address", None, Input::new(&form.address).into_any_element(), p)))
                    .child(div().w(px(92.)).flex_shrink_0().child(form_field("Port", None, Input::new(&form.port).into_any_element(), p))),
            )
            .child(div().pt(px(6.)).flex().flex_col().gap(px(8.)).child(field_label("Icon", p)).child(icons))
            .into_any_element()
    }

    fn host_sign_in_pane(&self, form: &HostForm, host: Option<&Host>, project: Option<&Project>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        group(
            p,
            vec![
                self.host_user_field(form, project, p, cx),
                self.host_credential_field(form, host, project, p, cx),
                self.host_agent_field(form, p, cx),
                self.host_forward_agent_field(form, project, p, cx),
            ],
        )
    }

    fn host_agent_field(&self, form: &HostForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        const OPTIONS: [(&str, AgentChoice); 3] = [("Any key", AgentChoice::Any), ("One key", AgentChoice::One), ("Off", AgentChoice::Off)];
        let labels = OPTIONS.map(|(label, choice)| (label, choice == form.agent));
        let choice = segmented("hf-agent", &labels, p, cx, |this, i, _, cx| {
            if let Some(form) = this.host_form() {
                form.agent = OPTIONS[i].1;
                // The only key there is needs no picking.
                if form.agent == AgentChoice::One
                    && form.agent_key.is_none()
                    && let Some(Ok([key])) = form.agent_keys.as_ref().map(|keys| keys.as_ref().map(Vec::as_slice))
                {
                    form.agent_key = Some(key.fingerprint.clone());
                }
                form.error = None;
            }
            cx.notify();
        });
        let no_agent = Agent::from_setting(&self.settings.ssh_agent).is_none();
        let hint_for = |choice| match choice {
            AgentChoice::Off => "The SSH agent isn't used for this host.",
            _ if no_agent => "There is no SSH agent to use: Settings → Security & privacy says where Komando looks for one.",
            AgentChoice::Any => {
                "Signs in with the keys your SSH agent holds, such as 1Password's or a YubiKey's. A key or password saved for the host goes first."
            }
            AgentChoice::One => {
                "Only this key is offered, so a server that counts each key as a failed try doesn't turn you away first."
            }
        };
        stacked_steady("SSH agent", hint_for(form.agent), &OPTIONS.map(|(_, choice)| hint_for(choice)), p)
            .child(div().flex().child(choice))
            .when(form.agent == AgentChoice::One && !no_agent, |el| el.child(self.agent_key_list(form, p, cx)))
            .into_any_element()
    }

    /// The agent's keys to pick the Host's one from, and the one it has if the agent doesn't
    /// hold it now.
    fn agent_key_list(&self, form: &HostForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let keys = match &form.agent_keys {
            None => return hint_text("Asking the SSH agent for its keys…".into(), p),
            Some(Err(err)) => return hint_text(err.clone(), p),
            Some(Ok(keys)) => keys,
        };
        let mut rows: Vec<(agent::Key, bool)> = keys.iter().map(|key| (key.clone(), true)).collect();
        if let Some(chosen) = &form.agent_key
            && !keys.iter().any(|key| &key.fingerprint == chosen)
        {
            let missing = agent::Key { fingerprint: chosen.clone(), algorithm: String::new(), comment: String::new(), certificate: false };
            rows.insert(0, (missing, false));
        }
        if rows.is_empty() {
            return hint_text("The SSH agent holds no keys. Add one to it, then open this form again.".into(), p);
        }
        let items = rows.into_iter().enumerate().map(|(i, (key, held))| {
            let selected = form.agent_key.as_ref() == Some(&key.fingerprint);
            let label = if held { key.label().to_string() } else { "Not in the agent now".to_string() };
            let mut detail = key.algorithm.clone();
            if key.certificate {
                detail.push_str(" certificate");
            }
            // Without a comment the label is the fingerprint already.
            if !held || !key.comment.trim().is_empty() {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(&key.fingerprint);
            }
            let fingerprint = key.fingerprint.clone();
            // On the selected row's fill, its content in the selection's colors.
            let tp = if selected { p.highlighted() } else { p };
            div()
                .id(("hf-agent-key", i))
                .role(gpui::Role::RadioButton)
                .aria_label(SharedString::from(label.clone()))
                .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
                .tab_index(0)
                .focus_visible(move |s| crate::ui::widgets::focus_outline(s, p.focus))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .rounded(p.corner(8.))
                .border_1()
                .border_color(if selected { p.brand } else { p.border })
                .cursor_pointer()
                .when(selected, |el| el.bg(p.brand_soft))
                .when(!selected, |el| el.hover(|s| s.bg(p.hover)))
                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                    if let Some(form) = this.host_form() {
                        form.agent_key = Some(fingerprint.clone());
                        form.error = None;
                    }
                    cx.notify();
                }))
                .child(icon_el("key-round", 14., if held { tp.text_muted } else { tp.text_faint }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().truncate().text_size(px(13.)).text_color(if held { tp.text } else { tp.text_muted }).child(label))
                        .when(!detail.is_empty(), |el| {
                            el.child(div().truncate().text_size(px(11.5)).font_family(p.mono_family).text_color(tp.text_muted).child(detail))
                        }),
                )
                .when(selected, |el| el.child(icon_el("check", 14., tp.brand)))
        });
        div().flex().flex_col().gap(px(6.)).children(items).into_any_element()
    }

    fn host_forward_agent_field(&self, form: &HostForm, project: Option<&Project>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let options = [("From project", Source::Project), ("On", Source::Own), ("Off", Source::Off)];
        let choice = host_choice("hf-forward-agent", &options, form.forward_agent, p, cx, |form, source| form.forward_agent = source);
        let hint_for = |source| match (source, project.is_some_and(|pr| pr.forward_agent)) {
            (Source::Project, false) => "The project doesn't forward the SSH agent.".to_string(),
            (Source::Project, true) => format!("The project forwards the SSH agent. {FORWARD_AGENT_WARNING}"),
            (Source::Own, _) => FORWARD_AGENT_WARNING.to_string(),
            (Source::Off, _) => "Not forwarded, even if the project forwards it.".to_string(),
        };
        let hints = options.map(|(_, source)| hint_for(source));
        stacked_steady("Agent forwarding", &hint_for(form.forward_agent), &hints.each_ref().map(String::as_str), p)
            .child(div().flex().child(choice))
            .into_any_element()
    }

    fn host_user_field(&self, form: &HostForm, project: Option<&Project>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let options = [("From project", Source::Project), ("Custom", Source::Own), ("Ask", Source::Off)];
        let choice = host_choice("hf-user", &options, form.user_source, p, cx, |form, source| form.user_source = source);
        let hint = match (form.user_source, project.and_then(|pr| pr.default_user.as_deref())) {
            (Source::Project, Some(user)) => format!("Signs in as {user}, the project's default user."),
            (Source::Project, None) => "The project sets no user, so it is asked when you connect.".to_string(),
            (Source::Own, _) => "Signs in as the user typed here.".to_string(),
            (Source::Off, _) => "Asked each time you connect.".to_string(),
        };
        stacked("User", &hint, p)
            .child(div().flex().child(choice))
            .when(form.user_source == Source::Own, |el| el.child(Input::new(&form.user)))
            .into_any_element()
    }

    fn host_credential_field(
        &self,
        form: &HostForm,
        host: Option<&Host>,
        project: Option<&Project>,
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_saved = host.is_some_and(|h| h.credential.own().is_some());
        let project_credential = project.and_then(|pr| pr.credential.as_deref());
        let mut options = vec![("From project", SignIn::Project)];
        if has_saved {
            options.push(("Saved", SignIn::Saved));
        }
        options.push(("Key file", SignIn::KeyFile));
        options.push(("Ask", SignIn::Ask));
        let choice = host_choice("hf-sign-in", &options, form.sign_in, p, cx, |form, sign_in| form.sign_in = sign_in);
        let hint_for = |sign_in| match sign_in {
            SignIn::Project if project_credential.is_some() => {
                "Uses the key or password saved for the project, shared by all its hosts."
            }
            SignIn::Project => "The project has no saved key or password, so a password is asked when you connect.",
            SignIn::Saved => "Keeps the key or password already saved in the vault for this host.",
            SignIn::KeyFile => "The key is copied into the vault, encrypted. The file itself isn't needed afterwards.",
            SignIn::Ask if crate::policy::current().disable_saved_passwords => {
                "A password is asked each time, even if the project has one saved."
            }
            SignIn::Ask => "A password is asked each time, even if the project has one saved. Komando offers to save it for this host.",
        };
        let hints: Vec<&str> = options.iter().map(|(_, sign_in)| hint_for(*sign_in)).collect();
        stacked_steady("Key or password", hint_for(form.sign_in), &hints, p)
            .child(div().flex().child(choice))
            .when(form.sign_in == SignIn::KeyFile, |el| el.child(key_file_row(&form.key_path, "hf", p, cx)))
            .into_any_element()
    }

    fn host_jump_pane(&self, form: &HostForm, project: Option<&Project>, color: Hsla, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let project_jumps = project.map(|pr| pr.jump_hosts.clone()).unwrap_or_default();
        let through_project = form.use_project_jumps && !project_jumps.is_empty();
        let mut hops: Vec<Hop> = vec![];
        if through_project {
            hops.extend(project_jumps.iter().map(|jump| Hop { icon: "waypoints".into(), label: jump.label(), note: Some("project") }));
        }
        hops.extend(typed_hops(&form.jumps, cx));
        let name = form.name.read(cx).value().trim().to_string();
        let end = Hop { icon: form.icon.clone(), label: if name.is_empty() { "This host".into() } else { name }, note: None };
        let hint = if hops.is_empty() {
            "Connects directly from this PC."
        } else {
            "Komando signs in to each jump host in turn, left to right, then reaches the host from the last."
        };
        let project_hint = format!("Set in the project: {}.", project_jumps.iter().map(JumpHost::label).collect::<Vec<_>>().join(", "));
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(route_preview(hops, end, color, hint, p))
            .when(!project_jumps.is_empty(), |el| {
                el.child(group(
                    p,
                    vec![setting_row(
                        p,
                        "Start with the project's jump hosts",
                        &project_hint,
                        switch("hf-project-jumps".into(), "Start with the project's jump hosts", form.use_project_jumps, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| {
                                if let Some(form) = this.host_form() {
                                    form.use_project_jumps = !form.use_project_jumps;
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    )],
                ))
            })
            .child(settings_block(
                if project_jumps.is_empty() { "Jump hosts" } else { "Then its own" },
                p,
                self.jump_list("hf", &form.jumps, p, cx),
            ))
            .into_any_element()
    }

    fn host_terminal_pane(&self, form: &HostForm, project: Option<&Project>, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let project_commands = project.map(|pr| pr.startup_commands.clone()).unwrap_or_default();
        let inherited = (!project_commands.is_empty()).then(|| {
            let hint = format!("{}, typed before this host's own.", crate::ui::widgets::plural(project_commands.len(), "command"));
            group(
                p,
                vec![
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(setting_row(
                            p,
                            "Run the project's commands first",
                            &hint,
                            switch("hf-project-commands".into(), "Run the project's commands first", form.run_project_commands, p)
                                .on_click(cx.listener_in(|this, _: &ClickEvent, _, cx| {
                                    if let Some(form) = this.host_form() {
                                        form.run_project_commands = !form.run_project_commands;
                                    }
                                    cx.notify();
                                }))
                                .into_any_element(),
                        ))
                        .when(form.run_project_commands, |el| {
                            el.child(commands_preview(&project_commands.iter().map(StartupCommand::label).collect::<Vec<_>>(), p))
                        })
                        .into_any_element(),
                ],
            )
        });
        let commands = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(inherited)
            .child(self.command_list("hf-cmd", &form.commands, p, cx))
            .child(hint_text(COMMANDS_HINT.into(), p));
        let project_highlights = project.is_none_or(|pr| pr.highlight);
        let highlight = highlight_row(
            "hf-highlight",
            form.highlight,
            if project_highlights { HIGHLIGHT_HINT } else { "Off for every host in this project. Turn it on in the project first." },
            p,
            cx,
            |this| {
                if let Some(form) = this.host_form() {
                    form.highlight = !form.highlight;
                }
            },
        );
        const CLIPBOARD: [(&str, Option<bool>); 3] = [("As in Settings", None), ("Allow", Some(true)), ("Never", Some(false))];
        let labels = CLIPBOARD.map(|(label, choice)| (label, choice == form.clipboard));
        let clipboard = setting_row(
            p,
            "Programs may copy to the clipboard",
            "When a program on the host, such as tmux or vim, copies text to your clipboard. Settings → Terminal input has the default.",
            segmented("hf-clipboard", &labels, p, cx, |this, i, _, cx| {
                if let Some(form) = this.host_form() {
                    form.clipboard = CLIPBOARD[i].1;
                }
                cx.notify();
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(settings_block("Startup commands", p, commands.into_any_element()))
            .child(settings_block("Output", p, group(p, vec![highlight, clipboard])))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_added_without_a_project_share_one() {
        let mut projects = vec![Project::new("Atlas", "red", "folder")];
        assert_eq!(first_project(&mut projects), 1);
        assert_eq!(first_project(&mut projects), 1, "not another of the same name");
        assert_eq!(projects.len(), 2);
    }
}
