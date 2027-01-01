//! Quick connect, confirmations and the other dialogs over the window, and how they open
//! and close.

use super::*;
use super::forms::UnsavedForm;
use crate::text::contains_ignore_case;

impl Overlay {
    /// The open host or project form, which asks before closing throws changes away.
    fn unsaved_form(&self) -> Option<&dyn UnsavedForm> {
        match self {
            Overlay::HostForm(form) => Some(form),
            Overlay::ProjectForm(form) => Some(form),
            _ => None,
        }
    }

    fn unsaved_form_mut(&mut self) -> Option<&mut dyn UnsavedForm> {
        match self {
            Overlay::HostForm(form) => Some(form),
            Overlay::ProjectForm(form) => Some(form),
            _ => None,
        }
    }
}

impl Workspace {
    // ---- overlays: picker and forms ----------------------------------------------------

    pub(super) fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_picker_for(PickerPurpose::Connect, window, cx);
    }

    /// Settings → General → On launch: pick any local shell, project shell or host to open at
    /// start, using the same searchable dialog as quick connect.
    pub(super) fn open_launch_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_picker_for(PickerPurpose::OnLaunch, window, cx);
    }

    fn open_picker_for(&mut self, purpose: PickerPurpose, window: &mut Window, cx: &mut Context<Self>) {
        // Replacing an open form would lose what was typed into it.
        if self.modal_open(cx) {
            return;
        }
        let placeholder = match purpose {
            PickerPurpose::Connect => "Search hosts, shells and serial ports…",
            PickerPurpose::OnLaunch => "Search hosts and local shells…",
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_entered(&query, window, move |this, query, event: &InputEvent, window, cx| match event {
            // A new query starts again at its best match.
            InputEvent::Change => {
                let found = this.picker_results(&query.read(cx).value(), purpose);
                if let Some(Overlay::Picker { results, selected, scroll, .. }) = &mut this.w.overlay {
                    *results = found;
                    *selected = 0;
                    scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                }
                cx.notify()
            }
            // Ctrl+Enter: another Session on it, like Ctrl+click in the sidebar.
            InputEvent::PressEnter { secondary, .. } => {
                let item = match &this.w.overlay {
                    Some(Overlay::Picker { results, selected, .. }) if !results.is_empty() => {
                        Some(results[(*selected).min(results.len() - 1)].item.clone())
                    }
                    _ => None,
                };
                if let Some(item) = item {
                    this.pick(item, *secondary, window, cx);
                }
            }
            _ => {}
        });
        self._subscriptions.push(sub);
        query.update(cx, |q, cx| q.focus(window, cx));
        let results = self.picker_results("", purpose);
        self.w.overlay = Some(Overlay::Picker {
            query,
            results,
            selected: 0,
            scroll: gpui::UniformListScrollHandle::new(),
            purpose,
        });
        cx.notify();
    }

    /// Move quick connect's selection one result down (or up), wrapping at the ends, and
    /// scroll it into view.
    fn step_picker(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(Overlay::Picker { results, selected, scroll, .. }) = &mut self.w.overlay else { return };
        let count = results.len();
        if count == 0 {
            return;
        }
        let current = (*selected).min(count - 1);
        *selected = if down { (current + 1) % count } else { (current + count - 1) % count };
        // The cards stay above the list; only the Hosts scroll.
        let local = local_results(results);
        scroll.scroll_to_item(selected.saturating_sub(local), gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Quick connect (or startup session picker): every sidebar item, filtered by name, address
    /// (with its port), user or Project. Only matching Hosts and shells are cloned.
    fn picker_results(&self, query: &str, purpose: PickerPurpose) -> Vec<PickerResult> {
        use std::fmt::Write as _;

        let needle = query.trim().to_lowercase();
        let mut hay = String::with_capacity(128);
        let open_items: HashSet<&ItemKey> = if purpose == PickerPurpose::Connect {
            self.sessions.iter().map(|session| session.item()).collect()
        } else {
            HashSet::new()
        };
        let is_open = |item: &SidebarItem| !open_items.is_empty() && open_items.contains(&item.key());
        // Collect shells, serial ports and hosts in separate buckets so they land in final
        // order (shells -> serial ports -> hosts) without an O(N log N) sort per keystroke.
        let mut results: Vec<PickerResult> = Vec::new();
        let mut push_standalone = |shell: &LocalShell| {
            if !needle.is_empty() {
                hay.clear();
                let _ = write!(&mut hay, "{}  local", shell.name);
                if !contains_ignore_case(&hay, &needle) {
                    return;
                }
            }
            let icon = crate::icons::shell_icon(shell).to_string();
            let name = shell.name.clone();
            let item = SidebarItem::Shell { project: None, shell: shell.clone() };
            let open = is_open(&item);
            results.push(PickerResult { item, icon, color: None, name: name.into(), detail: "Local shell".into(), open });
        };
        match &self.library.shells {
            Some(saved) => saved.iter().for_each(&mut push_standalone),
            None => crate::model::default_shells().iter().for_each(&mut push_standalone),
        }
        if purpose == PickerPurpose::Connect {
            for shell in &self.orphan_shells() {
                push_standalone(shell);
            }
        }

        let mut hosts: Vec<PickerResult> = Vec::new();
        let host_map = self.library.host_indices();
        for project in &self.library.projects {
            let mut project_tag = None;
            for id in &project.hosts {
                let Some(&host_ix) = host_map.get(id.as_str()) else { continue };
                let host = &self.library.hosts[host_ix];
                let Some(detail) = picker_host_detail(host, project, &needle, &mut hay) else { continue };
                let tag = Arc::clone(project_tag.get_or_insert_with(|| ProjectTag::of(project)));
                let item = SidebarItem::Host { project: tag, host: Arc::new(host.clone()) };
                let open = is_open(&item);
                hosts.push(PickerResult {
                    icon: item.icon(),
                    item,
                    color: Some(project_color(host.color.as_deref().unwrap_or(&project.color))),
                    name: host.name.clone().into(),
                    detail: detail.into(),
                    open,
                });
            }
            for shell in &project.shells {
                if !needle.is_empty() {
                    hay.clear();
                    let _ = write!(&mut hay, "{} {} local", shell.name, project.name);
                    if !contains_ignore_case(&hay, &needle) {
                        continue;
                    }
                }
                let icon = crate::icons::shell_icon(shell).to_string();
                let name = shell.name.clone();
                let detail = format!("Local shell · {}", project.name);
                let tag = Arc::clone(project_tag.get_or_insert_with(|| ProjectTag::of(project)));
                let item = SidebarItem::Shell { project: Some(tag), shell: shell.clone() };
                let open = is_open(&item);
                results.push(PickerResult { item, icon, color: None, name: name.into(), detail: detail.into(), open });
            }
        }

        if purpose == PickerPurpose::Connect {
            for port in self.serial_items() {
                if !needle.is_empty() {
                    hay.clear();
                    let product = port.product.as_deref().unwrap_or("");
                    let _ = write!(&mut hay, "{} {} {product} serial console", port.name, port.port);
                    if !contains_ignore_case(&hay, &needle) {
                        continue;
                    }
                }
                let detail = match port.detail() {
                    Some(detail) if detail != port.name => format!("Serial port · {detail}"),
                    _ => "Serial port".to_string(),
                };
                let name = port.name.clone();
                let item = SidebarItem::Serial(Arc::new(port));
                let open = is_open(&item);
                results.push(PickerResult { item, icon: "usb".into(), color: None, name: name.into(), detail: detail.into(), open });
            }
            let extras = self.serial_picker_extras(query, &results);
            results.extend(extras);
        }

        results.extend(hosts);
        results
    }

    /// Open what quick connect found (and reveal it in the sidebar), or save the chosen startup
    /// session when opened from Settings → General → On launch.
    pub(super) fn pick(&mut self, item: SidebarItem, another: bool, window: &mut Window, cx: &mut Context<Self>) {
        let purpose = match self.w.overlay.take() {
            Some(Overlay::Picker { purpose, .. }) => purpose,
            _ => PickerPurpose::Connect,
        };
        if purpose == PickerPurpose::OnLaunch {
            match item {
                SidebarItem::Shell { project, shell } => {
                    self.set_on_launch(
                        crate::model::OnLaunch::Shell { project: project.map(|p| p.id.clone()), shell: shell.name },
                        cx,
                    );
                }
                SidebarItem::Host { project, host } => {
                    let policy = crate::policy::current();
                    let keep = match &self.settings.on_launch {
                        crate::model::OnLaunch::Host { project: p, host: h, protocol }
                            if p == &project.id && h == &host.id && host.offers(*protocol) && !policy.blocks(*protocol) =>
                        {
                            Some(*protocol)
                        }
                        _ => None,
                    };
                    let protocol = keep.unwrap_or_else(|| {
                        let preferred = host.opens_with();
                        if !policy.blocks(preferred) {
                            preferred
                        } else {
                            host.sessions().into_iter().find(|p| !policy.blocks(*p)).unwrap_or(preferred)
                        }
                    });
                    self.set_on_launch(
                        crate::model::OnLaunch::Host { project: project.id.clone(), host: host.id.clone(), protocol },
                        cx,
                    );
                }
                SidebarItem::Serial(_) => {}
            }
            return;
        }
        let key = item.key();
        if let ItemKey::Host { project, .. } | ItemKey::Shell { project: Some(project), .. } = &key {
            self.set_project_collapsed(project, false, cx);
        }
        self.activate_item(item, another, window, cx);
        self.w.nav.cursor = Some(NavTarget::Item(key));
        self.w.nav.reveal = true;
    }

    /// The search box of a form's icon picker.
    pub(super) fn new_icon_query(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search icons by name or brand"));
        let sub = cx.subscribe_entered(&query, window, |_, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        query
    }

    pub(super) fn confirm_delete_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.prompt_open(cx) {
            return;
        }
        let Some(host) = self.library.host(&host_id) else { return };
        let projects = self.library.projects.iter().filter(|p| p.hosts.contains(&host_id)).count();
        let mut body = format!("{} ({}) is removed from Komando.", host.name, host.address);
        if projects > 1 {
            body.push_str(&format!(" It is in {projects} projects and leaves all of them."));
        }
        body.push_str(" Its open sessions are closed. A saved key or password stays in the vault.");
        self.w.overlay = Some(Overlay::Confirm {
            title: format!("Delete {}?", host.name),
            body,
            action: ConfirmAction::DeleteHost(host_id),
        });
        cx.notify();
    }

    pub(super) fn confirm_delete_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        if self.prompt_open(cx) {
            return;
        }
        let Some(project) = self.library.project(&project_id) else { return };
        let only_here = self.library.hosts_only_in(project);
        let total = project.hosts.len();
        let body = match only_here {
            0 if project.hosts.is_empty() => "It has no hosts. Open sessions in this project are closed.".to_string(),
            0 => "Its hosts are also in other projects and stay there. Open sessions in this project are closed.".to_string(),
            n if n < total => {
                let others = if total - n == 1 { "the other is also in another project and stays there" } else { "the others are also in other projects and stay there" };
                format!("{n} of its {total} hosts {} deleted too; {others}. Open sessions in this project are closed.", if n == 1 { "is" } else { "are" })
            }
            1 => "Its 1 host is deleted too. Open sessions in this project are closed.".to_string(),
            n => format!("Its {n} hosts are deleted too. Open sessions in this project are closed."),
        };
        self.w.overlay = Some(Overlay::Confirm { title: format!("Delete {}?", project.name), body, action: ConfirmAction::DeleteProject(project_id) });
        cx.notify();
    }

    fn run_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Confirm { action, .. }) = self.w.overlay.take() else { return };
        let mut library = self.library.clone();
        match &action {
            ConfirmAction::DeleteHost(id) => library.remove_host(id),
            ConfirmAction::DeleteProject(id) => library.remove_project(id),
            ConfirmAction::Disconnect(id) => {
                self.disconnect_session(*id, window, cx);
                return;
            }
            ConfirmAction::Close(id) => {
                self.end_session(*id, EndRequest::CloseNow, window, cx);
                return;
            }
            ConfirmAction::CloseAll(key) => {
                self.end_item_sessions(key, true, window, cx);
                return;
            }
            ConfirmAction::CloseRow { key, dont_ask } => {
                if *dont_ask {
                    self.settings.confirm_close_all = false;
                    self.save_settings_and_notify(cx);
                }
                // Asked already, printing output or not.
                self.end_item_sessions(key, true, window, cx);
                return;
            }
            ConfirmAction::DeleteAllHistory => {
                self.delete_all_history(cx);
                self.focus_active(window, cx);
                return;
            }
            ConfirmAction::DeleteCredential(id) => {
                self.delete_credential(id, cx);
                self.focus_active(window, cx);
                return;
            }
            ConfirmAction::ForgetCertificates => {
                match std::fs::remove_file(self.data_dir.join(crate::desktop::trust::FILE)) {
                    Ok(()) => self.show_toast("Trusted RDP certificates forgotten.", cx),
                    Err(err) => self.show_toast(format!("Couldn't forget the certificates: {err}"), cx),
                }
                self.focus_active(window, cx);
                return;
            }
            ConfirmAction::ForgetOutdated => {
                match std::fs::remove_file(self.data_dir.join(crate::session::outdated::FILE)) {
                    Ok(()) => self.show_toast("Servers allowed to use outdated encryption forgotten.", cx),
                    Err(err) => self.show_toast(format!("Couldn't forget the servers: {err}"), cx),
                }
                self.focus_active(window, cx);
                return;
            }
            ConfirmAction::InstallUpdate => {
                self.install_update(cx);
                self.focus_active(window, cx);
                return;
            }
            ConfirmAction::RestartForUpdate => {
                self.restart_for_update(cx);
                return;
            }
        }
        // Persist before closing Sessions or removing sidebar state: a failed deletion
        // should leave the saved library and its running Sessions intact.
        if let Err(err) = self.save_library(&library) {
            self.show_toast(format!("Couldn't delete: {err:#}"), cx);
            self.focus_active(window, cx);
            return;
        }
        // A deleted Host's Command History goes with it.
        let kept = library.host_indices();
        for gone in self.library.hosts.iter().filter(|h| !kept.contains_key(h.id.as_str())) {
            if let Err(err) = crate::history::forget(&self.data_dir, &gone.id) {
                log::warn!("deleting the history of {}: {err:#}", gone.id);
            }
        }
        self.library = library;
        match action {
            // What is shown next comes up without leaving the page the user is on.
            ConfirmAction::DeleteHost(id) => {
                // Every Session of the Host, whatever its type.
                let next = self.discard_sessions(|s| s.kind().host_id() == Some(id.as_str()), cx);
                if let Some(next) = next {
                    self.sessions.activate(next);
                }
            }
            ConfirmAction::DeleteProject(id) => {
                if let Some(next) = self.discard_sessions(|s| s.project_id() == Some(id.as_str()), cx) {
                    self.sessions.activate(next);
                }
                self.set_project_collapsed(&id, false, cx);
            }
            ConfirmAction::DeleteAllHistory
            | ConfirmAction::DeleteCredential(_)
            | ConfirmAction::InstallUpdate
            | ConfirmAction::RestartForUpdate
            | ConfirmAction::ForgetCertificates
            | ConfirmAction::ForgetOutdated
            | ConfirmAction::Disconnect(_)
            | ConfirmAction::Close(_)
            | ConfirmAction::CloseAll(_)
            | ConfirmAction::CloseRow { .. } => {}
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Close and drop every Session that matches, e.g. those of a deleted Host. Returns what
    /// to show if the shown Session went; the caller shows it.
    pub(super) fn discard_sessions(&mut self, matches: impl Fn(&SessionEntry) -> bool, cx: &mut Context<Self>) -> Option<usize> {
        let removed = self.sessions.remove_where(matches);
        for entry in &removed.entries {
            self.cancel_completion_notification(entry.id());
            entry.ui.view.close(cx);
        }
        // The other half of a split one of them was in has its minimap back.
        self.sync_split_views(cx);
        // Another window that showed one shows its next one: the keyboard goes to it there,
        // unless a window draws it already.
        for (window, _) in removed.elsewhere {
            self.defer_in_window(window, cx, |this, window, cx| {
                if this.sessions.active().is_some_and(|id| this.sessions.shown_elsewhere(id).is_none()) {
                    this.focus_active(window, cx);
                }
            });
        }
        removed.show
    }

    pub(super) fn copy_host_address(&mut self, project_id: &str, host_id: &str, cx: &mut Context<Self>) {
        let Some(r) = self.library.resolve(project_id, host_id) else { return };
        let text = destination(&r);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        self.show_toast(format!("Copied {text}"), cx);
    }

    /// A press on the backdrop beside a dialog. Quick connect, a question and the history
    /// close; a host, project, shell, highlight or master password form stays, since a stray click would throw away what was
    /// typed into it, and so do the tour and the usage question after it. Escape, Cancel and the
    /// close button still close it.
    fn backdrop_pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            self.w.overlay,
            Some(
                Overlay::HostForm(_)
                    | Overlay::ProjectForm(_)
                    | Overlay::ShellForm
                    | Overlay::RuleForm(_)
                    | Overlay::SetForm(_)
                    | Overlay::SerialForm(_)
                    | Overlay::MasterPassword(_)
                    | Overlay::Tour(_)
                    | Overlay::UsageConsent(_)
            )
        ) {
            self.close_overlay(window, cx);
        }
    }

    /// Escape, Cancel or the close button. A host or project form with changes asks first, and
    /// closes when asked again (Escape twice).
    pub(super) fn cancel_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.w.overlay.as_ref().and_then(Overlay::unsaved_form).is_some_and(|form| form.changed(cx));
        if let Some(asking) = self.asking_discard()
            && changed
            && !*asking
        {
            *asking = true;
            // Off the form's fields, so typing doesn't change what the question is about.
            window.focus(&self.w.focus, cx);
            cx.notify();
            return;
        }
        self.close_overlay(window, cx);
    }

    /// "Keep editing": back to the form, as it was.
    pub(super) fn keep_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(asking) = self.asking_discard() {
            *asking = false;
        }
        let name = self.w.overlay.as_ref().and_then(Overlay::unsaved_form).map(|form| form.name_field());
        if let Some(name) = name {
            name.update(cx, |field, cx| field.focus(window, cx));
        }
        cx.notify();
    }

    /// Whether the open host or project form asks "Discard your changes?".
    pub(super) fn asking_discard(&mut self) -> Option<&mut bool> {
        Some(&mut self.w.overlay.as_mut()?.unsaved_form_mut()?.unsaved_mut().asking_discard)
    }

    pub(super) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.w.overlay, Some(Overlay::ShellForm)) {
            self.clear_shell_editor(window, cx);
        }
        if matches!(self.w.overlay, Some(Overlay::Tour(_))) && self.tour_closed(cx) {
            // The first tour is followed by the usage statistics question.
            self.ask_usage_consent(window, cx);
            return;
        }
        let closed = self.w.overlay.take();
        self.forget_pending_form();
        self.focus_active(window, cx);
        if let Some(Overlay::UsageConsent(consent)) = closed {
            self.usage_consent_closed(consent, window, cx);
        }
        cx.notify();
    }
}

/// How many of quick connect's results, from the first, are shells and serial ports: the
/// cards at its top (see `Workspace::picker_results`).
fn local_results(results: &[PickerResult]) -> usize {
    results.iter().take_while(|r| !matches!(r.item, SidebarItem::Host { .. })).count()
}

/// Quick connect's width in a window `window` wide: half of it, within bounds.
fn picker_width(window: f32) -> f32 {
    (window * 0.5).clamp(600., 860.)
}

impl Workspace {
    /// Render only the visible slice of host rows for `Overlay::Picker`'s `uniform_list`.
    fn render_picker_host_rows(
        &self,
        range: std::ops::Range<usize>,
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(Overlay::Picker { results, selected, .. }) = self.w.overlay.as_ref() else {
            return Vec::new();
        };
        let count = results.len();
        let selected = (*selected).min(count.saturating_sub(1));
        let local = local_results(results);
        let hosts = &results[local..];
        let end = range.end.min(hosts.len());
        let start = range.start.min(end);
        let mut out = Vec::with_capacity(end - start);
        for (offset, PickerResult { item, icon, color, name, detail, open }) in hosts[start..end].iter().enumerate() {
            let i = local + start + offset;
            let color = color.unwrap_or_else(|| shell_icon_color(icon, p));
            let item = item.clone();
            let tp = if i == selected { p.highlighted() } else { p };
            let row = div()
                .id(("pick", i))
                .role(gpui::Role::ListBoxOption)
                .aria_label(if *open { format!("{name}, {detail}, switch to tab") } else { format!("{name}, {detail}") })
                .aria_selected(i == selected)
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .cursor_pointer()
                .when(i == selected, |el| el.bg(p.active))
                .when(i != selected, |el| el.hover(|s| s.bg(p.hover)))
                .h(px(44.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(12.))
                .rounded(p.corner(8.))
                .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                    this.pick(item.clone(), event.modifiers().control, window, cx)
                }))
                .child(badge(icon, color, 26.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(13.)).font_weight(crate::theme::MEDIUM).text_color(tp.text).truncate().child(name.clone()))
                        .child(div().text_size(px(12.)).text_color(tp.text_faint).truncate().child(detail.clone())),
                )
                // Like a browser's address bar offering an open tab: picking it shows
                // the open Session instead of connecting again.
                .when(*open, |el| el.child(switch_to_tab_badge(i == selected, p)));
            out.push(div().h(px(46.)).pb(px(2.)).child(row).into_any_element());
        }
        out
    }

    /// `window_size`: forms take two columns where it is wide enough, and quick connect grows
    /// with it. `top`: the height of the title bar above it, 0 in a full-screen desktop.
    pub(super) fn render_overlay(&self, window_size: gpui::Size<gpui::Pixels>, top: f32, p: AppPalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let wide = f32::from(window_size.width) >= WIDE_FORM_MIN_WINDOW;
        let overlay = self.w.overlay.as_ref()?;
        let asking_discard = overlay.unsaved_form().is_some_and(|form| form.unsaved().asking_discard);
        let body = match overlay {
            Overlay::Picker { query, results, selected, scroll, purpose } => {
                let count = results.len();
                let selected = (*selected).min(count.saturating_sub(1));
                let local = local_results(results);
                let title = match purpose {
                    PickerPurpose::Connect => "Quick connect",
                    PickerPurpose::OnLaunch => "Choose startup session",
                };
                let enter_label = match purpose {
                    PickerPurpose::OnLaunch => "Choose",
                    PickerPurpose::Connect if results.get(selected).is_some_and(|r| r.open) => "Switch to tab",
                    PickerPurpose::Connect => "Open",
                };
                let width = picker_width(f32::from(window_size.width));
                // The Hosts' list takes about half the window's height.
                let list_height = (f32::from(window_size.height) * 0.5).clamp(280., 620.);
                let option = |i: usize, name: &SharedString, detail: &SharedString, open: bool, el: gpui::Stateful<gpui::Div>| {
                    el.role(gpui::Role::ListBoxOption)
                        .aria_label(if open { format!("{name}, {detail}, switch to tab") } else { format!("{name}, {detail}") })
                        .aria_selected(i == selected)
                        .aria_position_in_set(i + 1)
                        .aria_size_of_set(count)
                        .cursor_pointer()
                        // As the sidebar: the selection in the active color, the one under the
                        // pointer in the lighter hover one.
                        .when(i == selected, |el| el.bg(p.active))
                        .when(i != selected, |el| el.hover(|s| s.bg(p.hover)))
                };

                // Shells and serial ports, side by side in as many columns as fit.
                const CARD_GAP: f32 = 8.;
                const CARD_MIN: f32 = 170.;
                let inner = width - 2. * 14.;
                let columns = ((inner + CARD_GAP) / (CARD_MIN + CARD_GAP)).floor().max(1.);
                let card_width = ((inner - CARD_GAP * (columns - 1.)) / columns).floor();
                let cards = (local > 0).then(|| {
                    div()
                        .id("picker-local")
                        .role(gpui::Role::ListBox)
                        .aria_label("Local shells and serial ports")
                        .px(px(14.))
                        .pt(px(12.))
                        .pb(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(section_label("This PC", p))
                        .child(div().flex().flex_wrap().gap(px(CARD_GAP)).children(results[..local].iter().enumerate().map(
                            |(i, PickerResult { item, icon, color, name, detail, open })| {
                                let color = color.unwrap_or_else(|| shell_icon_color(icon, p));
                                let item = item.clone();
                                // On the selected card's fill, its text in the selection's colors.
                                let tp = if i == selected { p.highlighted() } else { p };
                                // The kind is the card's look; what's left says which one.
                                let short: SharedString = match &item {
                                    // "Serial port…", for a port typed in by name.
                                    SidebarItem::Serial(port) if port.port.is_empty() => "Open one by name".into(),
                                    _ => detail.strip_prefix("Local shell · ").map(|s| s.to_string().into()).unwrap_or_else(|| detail.clone()),
                                };
                                option(i, name, detail, *open, div().id(("pick", i)))
                                    .relative()
                                    .w(px(card_width))
                                    .h(px(56.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .rounded(p.corner(10.))
                                    .border_1()
                                    .border_color(if i == selected { p.brand.opacity(0.5) } else { p.border })
                                    .on_click(cx.listener_in(move |this, event: &ClickEvent, window, cx| {
                                        this.pick(item.clone(), event.modifiers().control, window, cx)
                                    }))
                                    .child(badge(icon, color, 28.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().truncate().text_size(px(13.)).font_weight(crate::theme::MEDIUM).text_color(tp.text).child(name.clone()))
                                            .child(div().truncate().text_size(px(11.5)).text_color(tp.text_faint).child(short)),
                                    )
                                    // Open already: picking it shows its tab (the footer says so).
                                    .when(*open, |el| {
                                        let dot = if i == selected { p.active_text } else { p.success };
                                        el.child(div().absolute().top(px(7.)).right(px(7.)).size(px(7.)).rounded_full().bg(dot))
                                    })
                            },
                        )))
                });

                let host_count = results.len().saturating_sub(local);
                let list = if results.is_empty() {
                    // A typo, or nothing to find yet: say which, and how to go on.
                    let hint = if self.library.hosts.is_empty() {
                        "No matches. Add a host with the + next to a project."
                    } else {
                        "No host or local shell matches. Search by name, address, port, user or project."
                    };
                    div()
                        .id("picker-list")
                        .role(gpui::Role::ListBox)
                        .aria_label("Hosts")
                        .p(px(22.))
                        .text_size(px(13.))
                        .text_color(p.text_faint)
                        .child(hint)
                        .into_any_element()
                } else {
                    // Virtualize the host rows so pickers with hundreds of hosts build only what's visible.
                    const ROW_H: f32 = 46.;
                    let content_h = (host_count as f32 * ROW_H).min(list_height);
                    div()
                        .id("picker-list-box")
                        .role(gpui::Role::ListBox)
                        .aria_label("Hosts")
                        // Gives way in a window too low for all of the card.
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .flex_shrink_1()
                        .p(px(6.))
                        .child(
                            gpui::uniform_list(
                                "picker-list",
                                host_count,
                                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                    this.render_picker_host_rows(range, p, cx)
                                }),
                            )
                            .track_scroll(scroll)
                            .h(px(content_h))
                            .min_h_0()
                            .flex_shrink_1(),
                        )
                        .into_any_element()
                };
                let show_list = host_count > 0 || results.is_empty();
                div()
                    .key_context(PICKER_CONTEXT)
                    .on_action(cx.listener_in(|this, _: &PickerUp, _, cx| this.step_picker(false, cx)))
                    .on_action(cx.listener_in(|this, _: &PickerDown, _, cx| this.step_picker(true, cx)))
                    .w(px(width))
                    .max_w_full()
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_shrink_0()
                            .p(px(14.))
                            .pt(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .border_b_1()
                            .border_color(p.border)
                            // As tall as the close button beside it, so the field starts below it.
                            .child(div().h(px(30.)).flex().items_center().child(section_label(title, p)))
                            .child(Input::new(query)),
                    )
                    .children(cards.map(|cards| div().flex_shrink_0().child(cards)))
                    .when(local > 0 && host_count > 0, |el| {
                        el.child(div().flex_shrink_0().px(px(14.)).pt(px(10.)).child(section_label("Hosts", p)))
                    })
                    .when(show_list, |el| el.child(list))
                    // Room under the cards when no Host matches.
                    .when(!show_list, |el| el.child(div().h(px(10.))))
                    // How to open another Session from here, which isn't obvious. Kept, faded,
                    // while nothing matches, so the card doesn't change height.
                    .child(
                            div()
                                .flex_shrink_0()
                                .when(count == 0, |el| el.opacity(0.4))
                                .px(px(14.))
                                .py(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(14.))
                                .border_t_1()
                                .border_color(p.border)
                                .text_size(px(11.5))
                                .text_color(p.text_faint)
                                // As wide as its longer label, so the next hint doesn't slide
                                // as the selection moves between open and closed hosts.
                                .child(
                                    div().flex().items_center().gap(px(6.)).child(kbd("Enter", p)).child(
                                        crate::ui::widgets::stable_label(enter_label, &["Switch to tab", "Open", "Choose"]),
                                    ),
                                )
                                .when(*purpose == PickerPurpose::Connect, |el| {
                                    el.child(div().flex().items_center().gap(px(6.)).child(kbd("Ctrl Enter", p)).child("New session"))
                                }),
                    )
                    .into_any_element()
            }
            Overlay::HostForm(form) => {
                // As wide as the window allows, up to its own width.
                let width = (f32::from(window_size.width) - 60.).clamp(forms::WIDE_FORM_WIDTH, forms::HOST_FORM_WIDTH);
                self.render_host_form(form, wide, width, p, cx)
            }
            Overlay::ProjectForm(form) => self.render_project_form(form, wide, p, cx),
            Overlay::ShellForm => self.render_shell_form(p, cx),
            Overlay::RuleForm(form) => self.render_rule_form(form, p, cx),
            Overlay::SetForm(form) => self.render_set_form(form, p, cx),
            Overlay::History(panel) => self.render_history(panel, p, cx),
            Overlay::Tour(tour) => self.render_tour(tour, p, cx),
            Overlay::UsageConsent(consent) => self.render_usage_consent(consent, p, cx),
            Overlay::SerialForm(form) => self.render_serial_form(form, p, cx),
            Overlay::MasterPassword(form) => self.render_master_password_form(form, p, cx),
            Overlay::Confirm { title, body, action } => div()
                .id("confirm-dialog")
                .role(gpui::Role::AlertDialog)
                .aria_label(title.clone())
                .track_focus(&self.w.question)
                .child(form_card(
                    p,
                    title,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .child(div().text_size(px(13.)).line_height(px(20.)).text_color(p.text_muted).child(body.clone()))
                        .when_some(match action {
                            ConfirmAction::CloseRow { dont_ask, .. } => Some(*dont_ask),
                            _ => None,
                        }, |el, ticked| {
                            let ws = cx.entity().downgrade();
                            el.child(crate::ui::widgets::labeled_checkbox("confirm-dont-ask", "Don't ask again", ticked, p, move |_, _, cx| {
                                let _ = ws.update(cx, |this, cx| {
                                    if let Some(Overlay::Confirm { action: ConfirmAction::CloseRow { dont_ask, .. }, .. }) = &mut this.w.overlay {
                                        *dont_ask = !*dont_ask;
                                    }
                                    cx.notify();
                                });
                            }))
                        })
                        .into_any_element(),
                    vec![
                        button("confirm-cancel", "Cancel", ButtonKind::Ghost, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.close_overlay(window, cx)))
                            .into_any_element(),
                        button("confirm-ok", match action {
                            ConfirmAction::Disconnect(_) => "Disconnect",
                            ConfirmAction::Close(_) | ConfirmAction::CloseAll(_) | ConfirmAction::CloseRow { .. } => "Close",
                            ConfirmAction::InstallUpdate => "Update and restart",
                            ConfirmAction::RestartForUpdate => "Restart now",
                            ConfirmAction::ForgetCertificates | ConfirmAction::ForgetOutdated => "Forget all",
                            _ => "Delete",
                        }, if matches!(action, ConfirmAction::InstallUpdate | ConfirmAction::RestartForUpdate) {
                            // Nothing is lost for good: the restart is what was asked for.
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Danger
                        }, p)
                            .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.run_confirm(window, cx)))
                            .into_any_element(),
                    ],
                ))
                .into_any_element(),
        };
        Some(
            div()
                .id("overlay-backdrop")
                .absolute()
                // Clicks stop here: without this the terminal underneath also gets them and
                // takes the keyboard focus away from the dialog's fields.
                .occlude()
                // Below the title bar, so the window can still be moved and closed.
                .top(px(top))
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(56.))
                .pb(px(24.))
                .bg(alpha(0x000000, if p.dark { 0.5 } else { 0.2 }))
                // Close on a press outside the card (not a form's). Not on click: selecting text in a field by
                // dragging past the card's edge ends outside it, and that must not close it.
                .on_mouse_down(MouseButton::Left, cx.listener_in(|this, _: &gpui::MouseDownEvent, window, cx| this.backdrop_pressed(window, cx)))
                .child(
                    div()
                        .id("overlay-card")
                        .h_auto()
                        // As tall as the window allows; a taller form scrolls its own middle.
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .rounded(p.corner(14.))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border)
                        .relative()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(body)
                        .child(
                            close_x("overlay-close", p)
                                .absolute()
                                .top(px(12.))
                                .right(px(12.))
                                .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.cancel_overlay(window, cx))),
                        ),
                )
                .when(asking_discard, |el| el.child(discard_question(p, cx)))
                .into_any_element(),
        )
    }
}

/// Match a pasted destination even when it spells out port 22. Build only the detail shown
/// in the picker, without resolving and copying Startup Commands, Port Forwards and credentials.
fn picker_host_detail(host: &Host, project: &Project, needle: &str, buf: &mut String) -> Option<String> {
    use std::fmt::Write as _;

    buf.clear();
    if !needle.is_empty() {
        let _ = write!(buf, "{} ", host.name);
    }
    let start = buf.len();
    if let Some(user) = host.user.or_project(project.default_user.as_ref()) {
        let _ = write!(buf, "{user}@");
    }
    buf.push_str(&host.address);
    if host.port != 22 {
        let _ = write!(buf, ":{}", host.port);
    }
    if !needle.is_empty() {
        let end = buf.len();
        if host.port == 22 && needle.ends_with(":22") {
            buf.push_str(":22");
        }
        let _ = write!(buf, " {} {}", project.name, host.port);
        if !contains_ignore_case(buf, needle) {
            return None;
        }
        buf.truncate(end);
    }
    let mut jumps = host.project_jumps(project).iter().chain(&host.jump_hosts);
    if let Some(first) = jumps.next() {
        let count = 1 + jumps.count();
        if count == 1 {
            let _ = write!(buf, " · via {}", first.address);
        } else {
            let _ = write!(buf, " · via {count} jump hosts");
        }
    }
    let _ = write!(buf, " · {}", project.name);
    Some(buf[start..].to_string())
}

#[cfg(test)]
mod picker_tests {
    use super::*;

    #[test]
    fn pasted_destinations_match_with_or_without_the_default_port() {
        let mut project = Project::new("Prod", "blue", "folder");
        project.default_user = Some("Ops".into());
        let mut host = Host::new("Web", "web.lan");
        let mut buf = String::new();
        for needle in ["ops@web.lan", "ops@web.lan:22", "web.lan:22", "prod", "22", "web ops@web.lan prod"] {
            assert_eq!(picker_host_detail(&host, &project, needle, &mut buf).as_deref(), Some("Ops@web.lan · Prod"));
        }
        assert!(picker_host_detail(&host, &project, "web.lan:2222", &mut buf).is_none());
        host.port = 2200;
        project.jump_hosts.push(model::JumpHost::new("edge"));
        assert_eq!(picker_host_detail(&host, &project, "ops@web.lan:2200", &mut buf).unwrap(), "Ops@web.lan:2200 · via edge · Prod");
        host.jump_hosts.push(model::JumpHost::new("inner"));
        assert!(picker_host_detail(&host, &project, "", &mut buf).unwrap().contains("via 2 jump hosts"));
        host.use_project_jump_hosts = false;
        assert!(picker_host_detail(&host, &project, "", &mut buf).unwrap().contains("via inner"));
    }

    #[test]
    fn case_insensitive_search_handles_ascii_and_unicode() {
        assert!(contains_ignore_case("Web01 root@10.0.0.5:2222 Prod", "root@10.0.0.5:2222"));
        assert!(contains_ignore_case("Web01 Prod", "web01"));
        assert!(contains_ignore_case("Web01 Prod", ""));
        assert!(!contains_ignore_case("Web01", "web01-long"));
        assert!(!contains_ignore_case("Web01", "db02"));
        assert!(contains_ignore_case("Ärger Server", "ärger"));
    }
}
