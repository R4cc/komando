//! Opening, connecting, reconnecting, splitting and closing Sessions, and the events
//! their views send.

use super::*;

impl Workspace {
    // ---- sessions ---------------------------------------------------------------------

    /// Items in sidebar order: standalone shells, then each Project's Hosts and shells.
    pub(super) fn sidebar_items(&self) -> Vec<SidebarItem> {
        let mut items: Vec<SidebarItem> = self
            .library
            .standalone_shells()
            .into_iter()
            .chain(self.orphan_shells())
            .map(|shell| SidebarItem::Shell { project: None, shell })
            .chain(self.serial_items().into_iter().map(|port| SidebarItem::Serial(Arc::new(port))))
            .collect();
        let hosts = self.library.host_indices();
        for project in &self.library.projects {
            let project = Arc::new(project.clone());
            items.extend(project.hosts.iter().filter_map(|id| hosts.get(id.as_str())).map(|&index| {
                SidebarItem::Host { project: project.clone(), host: Arc::new(self.library.hosts[index].clone()) }
            }));
            items.extend(project.shells.iter().map(|shell| SidebarItem::Shell { project: Some(project.clone()), shell: shell.clone() }));
        }
        items
    }

    /// Standalone shells removed in Settings whose Sessions are still open, so those Sessions
    /// stay reachable until they are closed.
    pub(super) fn orphan_shells(&self) -> Vec<LocalShell> {
        let saved = self.library.standalone_shells();
        let mut orphans: Vec<LocalShell> = vec![];
        for s in &self.sessions {
            if let (ItemKey::Shell { project: None, name }, SessionKind::Local { shell }) = (&s.item(), &s.kind())
                && !saved.iter().any(|saved| saved.name == *name)
                && !orphans.iter().any(|o| o.name == *name)
            {
                orphans.push(LocalShell { name: name.clone(), ..shell.clone() });
            }
        }
        orphans
    }

    /// The standalone shells the sidebar lists: those not hidden in Settings, plus any with
    /// Sessions open.
    pub(super) fn sidebar_shells(&self) -> Vec<LocalShell> {
        self.library
            .standalone_shells()
            .into_iter()
            .chain(self.orphan_shells())
            .filter(|shell| {
                !shell.hidden || self.sessions_of(&ItemKey::Shell { project: None, name: shell.name.clone() }).next().is_some()
            })
            .collect()
    }

    pub(super) fn sessions_of(&self, key: &ItemKey) -> impl Iterator<Item = &SessionEntry> {
        self.sessions.of(key)
    }

    /// Clicking a sidebar item: show the Session last shown for it (reconnecting it in place
    /// if it dropped, so the earlier output stays above), or open its default Session if it
    /// has none. `another` opens an additional Session for the same item: for a Host another
    /// terminal, or another of its default kind when it has no terminal.
    pub(super) fn activate_item(&mut self, item: SidebarItem, another: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A Serial Port takes one program at a time, so it has one Session (ADR 0021).
        let another = another && !matches!(item, SidebarItem::Serial(_));
        let key = item.key();
        if !another && let Some(id) = self.sessions.item_session(&key) {
            self.show_session(id, window, cx);
            return;
        }
        match item {
            SidebarItem::Host { project, host } => {
                let protocol = if another && host.offers(Protocol::Ssh) { Protocol::Ssh } else { host.opens_with() };
                self.open_kind(&project.id, &host.id, protocol, another, window, cx)
            }
            SidebarItem::Shell { project, shell } => self.open_local(project.map(|p| p.id.clone()), shell, window, cx),
            SidebarItem::Serial(port) => self.open_serial(port, window, cx),
        }
    }

    /// A Host's Session of one kind (a tab, or its menu): its main Session if it has one,
    /// shown and reconnected if it dropped, else a new one. `another` opens one more beside
    /// it, except for a Remote Desktop: a Host has one of each.
    pub(super) fn open_kind(&mut self, project_id: &str, host_id: &str, protocol: Protocol, another: bool, window: &mut Window, cx: &mut Context<Self>) {
        let item = ItemKey::Host { project: project_id.to_string(), host: host_id.to_string() };
        if (!another || protocol.is_desktop())
            && let Some(id) = self.sessions.main_of(&item, protocol)
        {
            self.show_session(id, window, cx);
            return;
        }
        // Clicked again while it waits for the Vault: it opens once, not twice, and in the window
        // it was clicked in last.
        let here = self.w.id;
        let waiting = self.pending.iter_mut().find(|(_, job)| {
            matches!(job, Pending::Open { project_id: p, host_id: h, protocol: waits, .. } if p == project_id && h == host_id && *waits == protocol)
        });
        if !another && let Some((asked_in, _)) = waiting {
            *asked_in = here;
            self.show_unlock("", window, cx);
            return;
        }
        match protocol {
            Protocol::Ssh => self.open_host(project_id, host_id, window, cx),
            Protocol::Sftp => self.open_files(project_id, host_id, window, cx),
            Protocol::Telnet => self.open_telnet(project_id, host_id, window, cx),
            Protocol::Ftp => self.open_ftp(project_id, host_id, window, cx),
            desktop => self.open_desktop(project_id, host_id, desktop, window, cx),
        }
    }

    /// Ctrl+Shift+E: from a Host's terminal (or desktop) to its files (over SFTP, else FTP),
    /// and from its files back to its terminal (SSH, else Telnet), when the Host offers that.
    pub(super) fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry() else { return };
        let ItemKey::Host { project, host } = entry.item().clone() else { return };
        let from_files = matches!(entry.kind(), SessionKind::Files { .. } | SessionKind::Ftp { .. });
        let Some(saved) = self.library.host(&host) else { return };
        let choices: &[Protocol] = if from_files { &[Protocol::Ssh, Protocol::Telnet] } else { &[Protocol::Sftp, Protocol::Ftp] };
        match choices.iter().copied().find(|&p| saved.offers(p)) {
            Some(to) => self.open_kind(&project, &host, to, false, window, cx),
            None => {
                let what = if from_files { "terminal" } else { "files" };
                let name = saved.name.clone();
                self.show_toast(format!("{name} has no {what}. Switch it on in Edit host… → Sessions."), cx);
            }
        }
    }

    pub(super) fn add_session(
        &mut self,
        item: ItemKey,
        kind: SessionKind,
        base_label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        // Files and FTP Sessions use their TerminalView only for a short connection log before
        // switching to the File Browser, so cap scrollback and skip minimap / command rail.
        let files_only = matches!(kind, SessionKind::Files { .. } | SessionKind::Ftp { .. });
        let scrollback = if files_only { self.settings.scrollback_lines.min(500) } else { self.settings.scrollback_lines };
        let pointer = self.settings.pointer.clone();
        let highlight = self.highlights_item(&item);
        let windows_selection = self.settings.windows_selection;
        let option_as_meta = self.settings.option_as_meta;
        let predictive_echo = if kind.predicts_typing() { self.settings.predictive_echo } else { crate::model::PredictiveEcho::Off };
        let auto_reconnect = kind.reconnects_by_itself() && self.settings.auto_reconnect;
        let cursor_shape = self.settings.cursor_shape;
        let cursor_blink = self.settings.cursor_blink;
        let command_rail = !files_only && self.settings.command_rail;
        // Kept per Host: Local Sessions have their shell's own history.
        let command_history = self.keeps_command_history() && matches!(kind, SessionKind::Ssh { .. });
        // Not in a split yet; `activate` below tells it if it opened into one.
        let minimap = !files_only && self.minimap_shown(false);
        let minimap_overlay = self.settings.minimap_placement == crate::model::MinimapPlacement::Over;
        let minimap_delay = std::time::Duration::from_millis(self.settings.minimap_delay_ms.into());
        let clipboard = self.clipboard_for(&item);
        let project_id = match &item {
            ItemKey::Host { project, .. } => Some(project.clone()),
            ItemKey::Shell { project, .. } => project.clone(),
            ItemKey::Serial { .. } => None,
        };
        if let Some(project_id) = &project_id {
            self.set_project_collapsed(project_id, false, cx);
        }
        let mut made = None;
        let id = self.sessions.add(item.clone(), kind.clone(), base_label, |id, label| {
            let view = cx.new(|cx| {
                let mut view = TerminalView::new(label.clone(), scrollback, window, cx);
                view.pointer = pointer;
                view.highlight = highlight;
                view.windows_selection = windows_selection;
                view.option_as_meta = option_as_meta;
                view.set_predictive_echo(predictive_echo);
                view.set_auto_reconnect(auto_reconnect, cx);
                view.set_cursor(cursor_shape, cursor_blink);
                view.command_rail = command_rail;
                view.command_history = command_history;
                view.minimap = minimap;
                view.minimap_overlay = minimap_overlay;
                view.minimap_delay = minimap_delay;
                view.clipboard = clipboard;
                view
            });
            let sub = Self::subscribe_terminal(id, &view, window, cx);
            made = Some(view.clone());
            SessionParts::new(SessionView::Terminal(view), label, sub, window)
        });
        // A Files or FTP Session's browser, shown in place of its connection log once connected.
        if let SessionKind::Files { host_id } | SessionKind::Ftp { host_id } = &kind {
            self.add_browser(id, host_id, window, cx);
        }
        // Into the split waiting for it, if any (see `Sessions::add`).
        self.activate(id, window, cx);
        made.expect("Sessions::add builds the payload")
    }

    /// Whether Session `id` shows as printing out of sight, in the sidebar and on its tab.
    fn busy_shown(&self, id: usize) -> bool {
        self.sessions.get(id).is_some_and(|entry| self.sessions.busy_out_of_sight(entry))
    }

    /// The Workspace's subscription to a terminal's view, in the window it is shown in.
    pub(super) fn subscribe_terminal(id: usize, view: &Entity<TerminalView>, window: &Window, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe_entered(view, window, move |this, view, event: &TerminalEvent, window, cx| match event {
            TerminalEvent::Changed => {
                let status = view.read(cx).status.clone();
                // Remote Desktops waiting to go through this Session can connect now.
                let connected = matches!(status, Status::Connected)
                    && this.sessions.get(id).is_some_and(|s| *s.status() != Status::Connected);
                if connected {
                    cx.defer_entered(window, move |this, window, cx| this.ssh_connected(id, window, cx));
                }
                let was_busy = this.busy_shown(id);
                this.sessions.set_busy(id, view.read(cx).busy);
                let changed = this.sessions.set_status(id, status.clone());
                // Most of these say nothing new for the window: a latency reply, a title a
                // program keeps animating in another Host's tab.
                let mut redraw = changed || this.busy_shown(id) != was_busy;
                let has_tab = this.sessions.has_tab_shown(id);
                if let Some(entry) = this.sessions.get_mut(id) {
                    let title = view.read(cx).title.clone();
                    redraw |= has_tab && entry.ui.title != title;
                    entry.ui.title = title;
                    // A Files Session's browser follows its connection, and takes the
                    // keyboard from the connection log once it shows.
                    if changed && let Some(browser) = entry.ui.browser.clone() {
                        match status {
                            Status::Connected => {
                                let sink = view.read(cx).sink();
                                browser.update(cx, |b, cx| b.connect(sink, cx));
                                // The connection log view is now hidden behind the File Browser.
                                view.update(cx, |v, _| v.release_render_caches());
                                if this.sessions.active() == Some(id) {
                                    cx.defer_entered(window, move |this, window, cx| this.focus_browser(id, window, cx));
                                }
                            }
                            Status::Disconnected(_) => browser.update(cx, |b, cx| b.disconnected(cx)),
                            Status::Connecting => {}
                        }
                    }
                }
                if let Some(entry) = this.sessions.get(id)
                    && this.completion_watches.update(id, entry.busy(), entry.status())
                {
                    let label = entry.label().to_string();
                    this.notify_output_done(id, &label, cx);
                }
                if redraw {
                    cx.notify();
                }
            }
            TerminalEvent::Remember { hop, at, what } => match what {
                session::Remembered::User(user) => this.save_user(id, *hop, at, user.clone(), cx),
                session::Remembered::Password(password) => {
                    if this.vault.is_some() {
                        this.save_password(id, *hop, at, password.clone(), cx);
                    } else {
                        this.pending.push((this.w.id, Pending::Save { session: id, hop: *hop, at: at.clone(), password: password.clone() }));
                        let host = match this.ftp_host_of(id) {
                            Some(host_id) => this.library.host(&host_id).map(|h| format!("{}'s FTP server", h.name)),
                            None => this.hop_target(id, *hop).map(|target| this.hop_name(&target)),
                        };
                        let reason = match host {
                            Some(name) => format!("To remember the password for {name}, Komando saves it in your vault."),
                            None => "To remember this password, Komando saves it in your vault.".to_string(),
                        };
                        this.show_unlock(reason, window, cx);
                    }
                }
            },
            TerminalEvent::Reconnect => this.reconnect(id, window, cx),
            TerminalEvent::Retry => this.retry(id, cx),
            TerminalEvent::Sized => {
                // A new Session opens alone: only a pane laid out like that has its size. Half
                // a split would start the next one at half width.
                let alone = !this.sessions.shown_split().is_some_and(|s| s.contains(id));
                if alone {
                    this.w.pane_size = view.read(cx).measured_size().or(this.w.pane_size);
                }
                this.start_waiting(cx);
            }
            TerminalEvent::Entered { line, at } => this.record_command(id, line, *at, cx),
            TerminalEvent::Unhighlight { rule } => this.unhighlight(rule, cx),
            // In a split, only the split's minimap goes.
            TerminalEvent::HideMinimap if this.sessions.in_split(id) && this.settings.minimap_in_split => {
                this.settings.minimap_in_split = false;
                this.apply_terminal_settings(cx);
                this.show_toast("Minimap hidden in split view. Turn it back on in Settings → Terminal.", cx);
            }
            TerminalEvent::HideMinimap => {
                this.settings.minimap = false;
                this.apply_terminal_settings(cx);
                this.show_toast("Minimap hidden. Turn it back on in Settings → Terminal.", cx);
            }
            TerminalEvent::CloseSplit => this.close_split(window, cx),
            TerminalEvent::ClipboardChoice { allow } => this.choose_clipboard(id, *allow, cx),
            TerminalEvent::ForwardFailed { forward, why } => this.forward_failed(id, forward, why, cx),
            TerminalEvent::StartupStopped { waited_for } => this.show_toast_for(
                format!("Startup commands stopped: \"{}\" didn't appear within a minute.", waited_for.trim()),
                Duration::from_secs(8),
                cx,
            ),
            TerminalEvent::EditHost { hop } => match this.hop_target(id, *hop) {
                Some(HopTarget::Jump(model::RouteJump { owner: model::JumpOwner::Project(project_id, _), .. })) => {
                    this.open_edit_project(project_id, window, cx)
                }
                Some(HopTarget::Host { project_id, host_id }) => this.open_edit_host(project_id, host_id, window, cx),
                // A Host's own Jump Host is edited in that Host's form.
                Some(HopTarget::Jump(_)) => {
                    let entry = this.sessions.get(id);
                    if let Some((Some(project_id), Some(host_id))) =
                        entry.map(|e| (e.project_id().map(str::to_string), e.kind().host_id().map(str::to_string)))
                    {
                        this.open_edit_host(project_id, host_id, window, cx);
                    }
                }
                None => {}
            },
        })
    }

    pub(super) fn open_local(&mut self, project_id: Option<String>, shell: LocalShell, window: &mut Window, cx: &mut Context<Self>) {
        let item = ItemKey::Shell { project: project_id, name: shell.name.clone() };
        let kind = SessionKind::Local { shell: shell.clone() };
        let view = self.add_session(item, kind, &shell.name, window, cx);
        self.start_when_sized(&view, cx);
    }

    /// Open a new terminal for a Host. If any Host on the way has a saved Credential, the
    /// Vault is unlocked first (or skipped, and passwords are asked instead).
    pub(super) fn open_host(&mut self, project_id: &str, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_ssh(project_id, host_id, Protocol::Ssh, window, cx);
    }

    /// Open a new Files Session for a Host, on a connection of its own, as `open_host` does.
    pub(super) fn open_files(&mut self, project_id: &str, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_ssh(project_id, host_id, Protocol::Sftp, window, cx);
    }

    /// Open a new Telnet terminal for a Host (ADR 0022). It signs in at the device's own prompt,
    /// so the Vault stays as it is.
    pub(super) fn open_telnet(&mut self, project_id: &str, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_host_session(project_id, host_id, Protocol::Telnet, window, cx);
    }

    /// Open a new FTP Session for a Host (ADR 0023), unlocking the Vault first when its FTP
    /// password is saved there.
    pub(super) fn open_ftp(&mut self, project_id: &str, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_ssh(project_id, host_id, Protocol::Ftp, window, cx);
    }

    fn open_ssh(&mut self, project_id: &str, host_id: &str, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        if self.host_needs_unlock(project_id, host_id, protocol) {
            let shown = self.sessions.active();
            self.pending.push((self.w.id, Pending::Open { project_id: project_id.into(), host_id: host_id.into(), protocol, shown }));
            // Opening the host says why, so the popover doesn't.
            self.show_unlock("", window, cx);
            return;
        }
        self.open_host_session(project_id, host_id, protocol, window, cx);
    }

    /// Connecting to the Host from this Project would read the locked Vault (see
    /// `ResolvedHost::signs_in_with_vault`; FTP has a password of its own). Opening and
    /// reconnecting both ask first.
    fn host_needs_unlock(&self, project_id: &str, host_id: &str, protocol: Protocol) -> bool {
        self.vault.is_none()
            && match protocol {
                Protocol::Ftp => self.library.host(host_id).is_some_and(|host| host.ftp_server.credential.is_some()),
                _ => self.library.resolve(project_id, host_id).is_some_and(|host| host.signs_in_with_vault()),
            }
    }


    /// A new terminal (`Protocol::Ssh`), Files Session (`Protocol::Sftp`), Telnet terminal
    /// (`Protocol::Telnet`) or FTP Session (`Protocol::Ftp`) for a Host, now.
    pub(super) fn open_host_session(&mut self, project_id: &str, host_id: &str, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        let Some(resolved) = self.library.resolve(project_id, host_id) else {
            // Nothing opens to take a waiting "Terminal here" `cd`.
            self.cd_on_open = None;
            return;
        };
        // Asked for before the Vault was unlocked or the app restarted (a saved tab): the Host
        // may not offer it any more.
        if !self.library.host(host_id).is_some_and(|host| host.offers(protocol)) {
            self.cd_on_open = None;
            let what = protocol.session_label();
            self.show_toast(format!("{} doesn't offer {what} any more. Switch it on in Edit host… → Sessions.", resolved.name), cx);
            return;
        }
        let item = ItemKey::Host { project: project_id.to_string(), host: host_id.to_string() };
        let kind = match protocol {
            Protocol::Sftp => SessionKind::Files { host_id: host_id.to_string() },
            Protocol::Telnet => SessionKind::Telnet { host_id: host_id.to_string() },
            Protocol::Ftp => SessionKind::Ftp { host_id: host_id.to_string() },
            _ => SessionKind::Ssh { host_id: host_id.to_string() },
        };
        let view = self.add_session(item, kind, &resolved.name, window, cx);
        self.start_when_sized(&view, cx);
    }

    /// Start a new Session's backend at the terminal pane's size: the size of the pane last
    /// laid out, or, before any was, once this one is. A shell started at a guessed size and
    /// resized as soon as the pane appears repaints, and Windows' pseudo-console leaves blank
    /// lines above the prompt when it does.
    pub(super) fn start_when_sized(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(id) = self.sessions.iter().find(|s| s.ui.view.terminal() == Some(view)).map(|s| s.id()) else { return };
        // Opened into a split: it gets half the room, which the last pane laid out may not
        // have had. Wait for its own pane.
        let in_split = self.sessions.in_split(id);
        let Some(entry) = self.sessions.get_mut(id) else { return };
        let size = view.read(cx).measured_size().or(self.w.pane_size.filter(|_| !in_split));
        match size {
            Some(size) => {
                view.update(cx, |v, _| v.assume_size(size));
                let (kind, project_id) = (entry.kind().clone(), entry.project_id().map(str::to_string));
                self.start_backend(view, &kind, project_id.as_deref(), cx);
            }
            None => {
                entry.ui.waiting_for_size = true;
                // In case no pane gets laid out (the window is hidden): start at a guess.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    let _ = this.update(cx, |this, cx| this.start_waiting(cx));
                })
                .detach();
            }
        }
    }

    /// Start the Sessions that were waiting for a terminal pane to be laid out.
    fn start_waiting(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<_> = self
            .sessions
            .iter_mut()
            .filter_map(|s| {
                let view = s.ui.view.terminal()?.clone();
                std::mem::take(&mut s.ui.waiting_for_size).then(|| (view, s.kind().clone(), s.project_id().map(str::to_string)))
            })
            .collect();
        for (view, kind, project_id) in waiting {
            if let Some(size) = self.w.pane_size {
                view.update(cx, |v, _| v.assume_size(size));
            }
            self.start_backend(&view, &kind, project_id.as_deref(), cx);
        }
    }

    pub(super) fn start_backend(&mut self, view: &Entity<TerminalView>, kind: &SessionKind, project_id: Option<&str>, cx: &mut Context<Self>) {
        let (term, proxy, size, retry) = {
            let v = view.read(cx);
            // Events of an earlier attempt in this terminal, still signing in, are not heard.
            (v.term(), v.proxy().attempt(), v.grid_size(), v.is_reconnecting())
        };
        // Here, where every Session of a Host starts or reconnects, however it was opened.
        if crate::policy::current().blocks(kind.protocol()) {
            view.update(cx, |v, _| v.begin_connect(None, vec![], false));
            let reason = format!("Your organization doesn't allow {} sessions.", kind.protocol().session_label());
            proxy.send(session::SessionEvent::Status(Status::Disconnected(reason)));
            return;
        }
        let sink = match kind {
            SessionKind::Local { shell } => {
                view.update(cx, |v, _| v.begin_connect(None, vec![], false));
                // Before the shell starts: one that exits at once says so after this.
                proxy.send(session::SessionEvent::Status(Status::Connected));
                match session::local::spawn(shell, size, term, proxy.clone()) {
                    Ok(sink) => Some(sink),
                    Err(err) => {
                        proxy.send(session::SessionEvent::Status(Status::Disconnected(format!("{err:#}"))));
                        None
                    }
                }
            }
            SessionKind::Ssh { host_id } | SessionKind::Files { host_id } => {
                let files_only = matches!(kind, SessionKind::Files { .. });
                let Some(host) = project_id.and_then(|p| self.library.resolve(p, host_id)) else {
                    view.update(cx, |v, _| v.begin_connect(None, vec![], false));
                    proxy.send(session::SessionEvent::Status(Status::Disconnected("This host is no longer saved.".into())));
                    return;
                };
                let cards = (!host.jump_hosts.is_empty()).then(|| {
                    host.jump_hosts.iter().map(|j| jump_card(&j.jump, &host.color)).chain([route_card(&host)]).collect()
                });
                // A terminal opened (or reconnected) by a Files Session's "Terminal here" goes to
                // its folder once the Host's own Startup Commands have run.
                let mut startup = if files_only { vec![] } else { host.startup_commands.clone() };
                let item = self.sessions.iter().find(|s| s.ui.view.terminal() == Some(view)).map(|s| s.item().clone());
                if !files_only && let Some(item) = item {
                    startup.extend(self.cd_on_open.take_if(|(waiting, _)| *waiting == item).map(|(_, line)| model::StartupCommand::new(line)));
                }
                view.update(cx, |v, _| v.begin_connect(cards, startup, true));
                let secret = |credential: Option<&str>| {
                    credential.and_then(|id| self.vault.as_ref()?.get(id)).map(|c| c.secret.clone())
                };
                let mut hops: Vec<ssh::Hop> = host
                    .jump_hosts
                    .iter()
                    .map(|j| ssh::Hop {
                        secret: secret(j.jump.credential.as_deref()),
                        name: j.jump.address.clone(),
                        address: j.jump.address.clone(),
                        port: j.jump.port,
                        user: j.jump.user.clone(),
                    })
                    .collect();
                let history_on = crate::history::address_label(&host.address, host.port);
                if let Some(entry) = self.sessions.iter_mut().find(|s| s.ui.view.terminal() == Some(view))
                    && !files_only
                {
                    entry.ui.history_on = Some(history_on);
                }
                let secret = |credential: Option<&str>| {
                    credential.and_then(|id| self.vault.as_ref()?.get(id)).map(|c| c.secret.clone())
                };
                hops.push(ssh::Hop {
                    secret: secret(host.credential.as_deref()),
                    name: host.name,
                    address: host.address,
                    port: host.port,
                    user: host.user,
                });
                let route = ssh::route(&hops);
                // Port Forwards and Agent Forwarding open with the Host's terminal (ADR 0015),
                // not with its files.
                let target = ssh::Target {
                    hops,
                    known_hosts: self.data_dir.join("known_hosts"),
                    forwards: if files_only { vec![] } else { host.port_forwards },
                    agent: session::agent::Agent::from_setting(&self.settings.ssh_agent),
                    host_agent: host.agent,
                    forward_agent: host.forward_agent && !files_only,
                    files_only,
                    compression: self.settings.ssh_compression,
                    retry,
                    policy: crate::policy::current(),
                };
                let sink = ssh::spawn(target, size, term, proxy);
                if files_only && let (Some(project_id), Some(route)) = (project_id, route) {
                    self.browse_on_terminal(view, project_id, host_id, route, cx);
                }
                Some(sink)
            }
            SessionKind::Telnet { host_id } => {
                view.update(cx, |v, _| v.begin_connect(None, vec![], true));
                let resolved = project_id.and_then(|p| self.library.resolve(p, host_id));
                let (Some(host), Some(resolved)) = (self.library.host(host_id), resolved) else {
                    proxy.send(session::SessionEvent::Status(Status::Disconnected("This host is no longer saved.".into())));
                    return;
                };
                let target = session::telnet::Target {
                    name: host.name.clone(),
                    address: host.address.clone(),
                    port: host.telnet_port,
                    skips_jump_hosts: !resolved.jump_hosts.is_empty(),
                    retry,
                };
                Some(session::telnet::spawn(target, size, term, proxy))
            }
            SessionKind::Ftp { host_id } => {
                view.update(cx, |v, _| v.begin_connect(None, vec![], true));
                let resolved = project_id.and_then(|p| self.library.resolve(p, host_id));
                let (Some(host), Some(resolved)) = (self.library.host(host_id), resolved) else {
                    proxy.send(session::SessionEvent::Status(Status::Disconnected("This host is no longer saved.".into())));
                    return;
                };
                let server = &host.ftp_server;
                let password = server.credential.as_deref().and_then(|id| self.vault.as_ref()?.get(id)).and_then(|c| match &c.secret {
                    Secret::Password { password } => Some(zeroize::Zeroizing::new(password.clone())),
                    Secret::PrivateKey { .. } => None,
                });
                let target = session::ftp::Target {
                    name: host.name.clone(),
                    address: host.address.clone(),
                    port: server.port,
                    tls: server.tls,
                    user: server.user.clone(),
                    password,
                    certificates: self.data_dir.join(crate::sftp::ftp::tls::FILE),
                    skips_jump_hosts: !resolved.jump_hosts.is_empty(),
                    save_password: !crate::policy::current().disable_saved_passwords,
                };
                Some(session::ftp::spawn(target, term, proxy))
            }
            SessionKind::Desktop { .. } => return,
            SessionKind::Serial { .. } => {
                self.start_serial(view, kind, cx);
                return;
            }
        };
        view.update(cx, |v, cx| {
            if let Some(sink) = sink {
                v.attach(sink);
            }
            v.set_status(Status::Connecting, cx);
        });
    }

    /// Start a new connection in the same terminal: the earlier output stays above. Like
    /// opening, it unlocks the Vault first when the Host signs in with a saved Credential.
    pub(super) fn reconnect(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.reconnect_with(id, true, window, cx);
    }

    /// The next automatic attempt after Session `id`'s connection was lost (ADR 0025). One that
    /// would need the Vault unlocked stops the trying instead: nobody may be there to unlock it,
    /// and the question would pop up out of nowhere. Enter still reconnects, asking first.
    pub(super) fn retry(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        let Some(view) = entry.ui.view.terminal().cloned() else { return };
        let needs_unlock = match (entry.kind(), entry.project_id()) {
            (SessionKind::Ssh { host_id }, Some(project_id)) => self.host_needs_unlock(project_id, host_id, entry.kind().protocol()),
            _ => false,
        };
        if needs_unlock || !view.read(cx).is_disconnected() {
            view.update(cx, |v, cx| v.stop_reconnecting(cx));
            return;
        }
        let (kind, project_id) = (entry.kind().clone(), entry.project_id().map(str::to_string));
        self.cancel_completion_notification(id);
        view.update(cx, |v, _| v.close_for_reconnect());
        // The keyboard stays where the user has it: this happens without them.
        self.start_backend(&view, &kind, project_id.as_deref(), cx);
    }

    /// `use_vault` false: the Vault stayed locked, so reconnect and ask for passwords instead.
    pub(super) fn reconnect_with(&mut self, id: usize, use_vault: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_completion_notification(id);
        let Some(entry) = self.sessions.get(id) else { return };
        let (view, kind, project_id) = (entry.ui.view.clone(), entry.kind().clone(), entry.project_id().map(str::to_string));
        let SessionView::Terminal(view) = view else {
            // Remote Desktops ask for the Vault themselves.
            self.connect_desktop(id, window, cx);
            self.focus_active(window, cx);
            return;
        };
        if let (true, SessionKind::Ssh { host_id } | SessionKind::Files { host_id } | SessionKind::Ftp { host_id }, Some(project_id)) =
            (use_vault, &kind, project_id.as_deref())
            && self.host_needs_unlock(project_id, host_id, kind.protocol())
        {
                // Clicked again while the prompt is up: reconnect once, not twice.
                if !self.pending.iter().any(|(_, job)| matches!(job, Pending::Reconnect { session } if *session == id)) {
                    self.pending.push((self.w.id, Pending::Reconnect { session: id }));
                }
                // Reconnecting says why, so the popover doesn't.
                self.show_unlock("", window, cx);
                return;
            }
        view.update(cx, |v, _| v.close_for_reconnect());
        self.start_backend(&view, &kind, project_id.as_deref(), cx);
        self.focus_active(window, cx);
    }

    /// A Files Session for `host_id` is connecting (`view` is its connection log) and will sign
    /// in along `route`: if the Host has an SSH terminal connected along the same route, as the
    /// same users, its browser starts on an SFTP channel of that terminal's connection while its
    /// own signs in (ADR 0028).
    fn browse_on_terminal(&mut self, view: &Entity<TerminalView>, project_id: &str, host_id: &str, route: String, cx: &mut Context<Self>) {
        let Some(browser) = self.sessions.iter().find(|s| s.ui.view.terminal() == Some(view)).and_then(|s| s.ui.browser.clone()) else {
            return;
        };
        if browser.read(cx).is_connected() {
            return;
        }
        let terminal = self.sessions.iter().find_map(|s| {
            let same_host = matches!(s.kind(), SessionKind::Ssh { host_id: h } if h == host_id) && s.project_id() == Some(project_id);
            (same_host && *s.status() == Status::Connected).then(|| s.ui.view.terminal()?.read(cx).sink()).flatten()
        });
        if let Some(answer) = terminal.and_then(|sink| sink.open_sftp()) {
            browser.update(cx, |b, cx| b.borrow(answer, route, cx));
        }
    }

    /// What one hop of a Session's way is: one of its Jump Hosts, or the Host at its end.
    pub(super) fn hop_target(&self, session_id: usize, hop: usize) -> Option<HopTarget> {
        let entry = self.sessions.get(session_id)?;
        let (SessionKind::Ssh { host_id } | SessionKind::Files { host_id }) = entry.kind() else { return None };
        let project_id = entry.project_id()?;
        let host = self.library.resolve(project_id, host_id)?;
        match host.jump_hosts.get(hop) {
            Some(jump) => Some(HopTarget::Jump(jump.clone())),
            None if hop == host.jump_hosts.len() || hop == crate::ui::terminal_view::THE_HOST => {
                Some(HopTarget::Host { project_id: project_id.into(), host_id: host_id.clone() })
            }
            None => None,
        }
    }

    /// Where hop `hop` of a Session leads now, by the Library: the Jump Host's or the Host's
    /// address and port, or for an FTP Session its server's.
    pub(super) fn hop_endpoint(&self, session_id: usize, hop: usize) -> Option<session::SignedInAt> {
        if let Some(host_id) = self.ftp_host_of(session_id) {
            let host = self.library.host(&host_id)?;
            return Some(session::SignedInAt { address: host.address.clone(), port: host.ftp_server.port });
        }
        match self.hop_target(session_id, hop)? {
            HopTarget::Jump(jump) => Some(session::SignedInAt { address: jump.jump.address.clone(), port: jump.jump.port }),
            HopTarget::Host { project_id, host_id } => {
                let host = self.library.resolve(&project_id, &host_id)?;
                Some(session::SignedInAt { address: host.address, port: host.port })
            }
        }
    }

    /// A hop's name as the user knows it: the Host's name, or the Jump Host's address.
    pub(super) fn hop_name(&self, target: &HopTarget) -> String {
        match target {
            HopTarget::Jump(jump) => jump.jump.address.clone(),
            HopTarget::Host { host_id, .. } => self.library.host(host_id).map(|h| h.name.clone()).unwrap_or_default(),
        }
    }

    pub(super) fn activate(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Drawn here from now on: a window that drew it shows its placeholder.
        match self.sessions.activate(id) {
            sessions::Shown::Here => {}
            sessions::Shown::Gone => return,
        }
        if matches!(self.w.page, Page::Settings(_)) {
            self.w.page = Page::Sessions;
        }
        // It may have just gone into a split (see `Sessions::add`).
        self.sync_split_views(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Show Session `id`, and connect it again if its connection dropped.
    pub(super) fn show_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(id, window, cx);
        if self.sessions.get(id).is_some_and(|s| !s.is_live()) {
            self.reconnect(id, window, cx);
        }
    }

    /// The file browser of Files or FTP Session `id`: it connects over the Session's
    /// connection once that is up.
    fn add_browser(&mut self, id: usize, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        let ftp = matches!(entry.kind(), SessionKind::Ftp { .. });
        let Some((label, target)) = self.browser_target(id) else { return };
        // "Terminal here" goes to an SSH terminal's shell, whose folders an FTP server's
        // needn't match.
        let terminal = !ftp && self.library.host(host_id).is_some_and(|h| h.offers(Protocol::Ssh));
        let protocol = match self.library.host(host_id) {
            Some(h) if ftp && !h.ftp_server.tls => "FTP",
            _ if ftp => "FTPS",
            _ => "SFTP",
        };
        let (favorites, transfers, show_hidden) = (self.favorites.clone(), self.transfers.clone(), self.settings.sftp_show_hidden);
        let extras = self.sftp_menu_extras();
        let host_id = host_id.to_string();
        let browser = cx.new(|cx| {
            let mut browser = FileBrowser::new(host_id, label.into(), target.into(), favorites, transfers, show_hidden, window, cx);
            browser.menu_extras = extras;
            browser.terminal = terminal;
            browser.protocol = protocol;
            browser
        });
        let sub = Self::subscribe_browser(id, &browser, window, cx);
        let Some(entry) = self.sessions.get_mut(id) else { return };
        entry.ui.browser = Some(browser);
        entry.ui._browser_subscription = Some(sub);
    }

    /// The Workspace's subscription to a Files or FTP Session's browser, in the window it is
    /// shown in.
    pub(super) fn subscribe_browser(id: usize, browser: &Entity<FileBrowser>, window: &Window, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe_entered(browser, window, move |this, browser, event: &BrowserEvent, window, cx| match event {
            BrowserEvent::ShowHidden(show) => {
                this.settings.sftp_show_hidden = *show;
                this.save_settings(cx);
            }
            BrowserEvent::Retry => match this.sessions.get(id) {
                Some(entry) if entry.is_live() => {
                    let sink = entry.ui.view.terminal().and_then(|v| v.read(cx).sink());
                    browser.update(cx, |b, cx| b.connect(sink, cx));
                }
                Some(_) => this.reconnect(id, window, cx),
                None => {}
            },
            BrowserEvent::ReconnectForTransfer => this.reconnect_for_transfer(id, browser, cx),
            BrowserEvent::JumpTo(dir) => this.terminal_here(id, dir, browser, window, cx),
            BrowserEvent::Borrowing => {
                if this.sessions.active() == Some(id) {
                    this.focus_browser(id, window, cx);
                }
                cx.notify();
            }
        })
    }

    fn reconnect_for_transfer(&mut self, id: usize, browser: &Entity<FileBrowser>, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        let Some(view) = entry.ui.view.terminal().cloned() else { return };
        let kind = entry.kind().clone();
        let project_id = entry.project_id().map(str::to_string);
        let connecting = browser.read(cx).is_connecting();
        let remote = browser.read(cx).remote();
        // Consult the terminal too: its status can lead the workspace's subscription.
        match &view.read(cx).status {
            Status::Connecting => {
                if !connecting {
                    browser.update(cx, |b, cx| b.reconnecting_for_transfer(cx));
                }
                return;
            }
            Status::Connected if connecting => return,
            Status::Connected if remote.as_ref().is_none_or(|remote| remote.transport_connected()) => {
                if remote.is_some_and(|remote| remote.is_connected()) {
                    return;
                }
                let sink = view.read(cx).sink();
                browser.update(cx, |b, cx| b.connect(sink, cx));
                return;
            }
            Status::Disconnected(reason) if reason == crate::session::CLOSED_BY_USER => return,
            _ => {}
        }
        if connecting {
            return;
        }
        if let (SessionKind::Files { host_id } | SessionKind::Ftp { host_id }, Some(project_id)) = (&kind, project_id.as_deref())
            && self.host_needs_unlock(project_id, host_id, kind.protocol())
        {
            return;
        }
        browser.update(cx, |b, cx| b.reconnecting_for_transfer(cx));
        view.update(cx, |v, _| v.close_for_reconnect());
        self.start_backend(&view, &kind, project_id.as_deref(), cx);
    }

    /// "Terminal here" in Files Session `id`: its Host's terminal goes to `dir`. A terminal
    /// at its prompt is sent `cd`; without one, a new terminal goes there once signed in.
    fn terminal_here(&mut self, id: usize, dir: &str, browser: &Entity<FileBrowser>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        // An FTP server's folders aren't the SSH server's.
        if !matches!(entry.kind(), SessionKind::Files { .. }) {
            return;
        }
        let item = entry.item().clone();
        let ItemKey::Host { project, host } = item.clone() else { return };
        if !self.library.host(&host).is_some_and(|h| h.offers(Protocol::Ssh)) {
            self.show_toast("This host has no terminal. Switch it on in Edit host… → Sessions.", cx);
            return;
        }
        let Some(line) = file_browser::cd_command(dir) else {
            self.show_toast("This folder's name has control characters, so it can't be typed into a terminal.", cx);
            return;
        };
        let terminal = self.sessions.main_of(&item, Protocol::Ssh).filter(|&t| self.sessions.get(t).is_some_and(|s| s.is_live()));
        let Some(terminal) = terminal else {
            // Connecting a terminal first: the line waits for its sign-in (see `start_backend`).
            self.cd_on_open = Some((item, line));
            self.open_kind(&project, &host, Protocol::Ssh, false, window, cx);
            return;
        };
        let Some(view) = self.sessions.get(terminal).and_then(|s| s.ui.view.terminal().cloned()) else { return };
        if view.update(cx, |v, cx| v.run_line(&line, cx)) {
            self.show_session(terminal, window, cx);
        } else {
            browser.update(cx, |b, cx| b.jump_refused(cx));
        }
    }

    pub(super) fn sidebar_width(&self, window: &Window) -> f32 {
        sidebar_width(self.settings.sidebar_width, f32::from(window.bounds().size.width))
    }

    pub(super) fn finish_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        // Any window's: the drag's release runs with no window.
        let resizing = self.states().any(|state| state.sidebar_resizing);
        if resizing {
            for state in self.states_mut() {
                state.sidebar_resizing = false;
            }
            self.save_settings(cx);
            cx.notify();
        }
    }

    pub(super) fn render_sidebar_divider(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let workspace = cx.entity().downgrade();
        div()
            .id("sidebar-divider")
            .group("sidebar-divider")
            .w(px(ISLAND_GAP))
            .h_full()
            .flex_shrink_0()
            .flex()
            .justify_center()
            .py(px(14.))
            .cursor_col_resize()
            .tooltip(|window, cx| Tooltip::new("Drag to resize sidebar").build(window, cx))
            .on_drag(SidebarDivider, move |_, _, _, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.w.sidebar_resizing = true;
                    this.w.drop_target = None;
                    cx.notify();
                });
                let workspace = workspace.clone();
                cx.new(|cx| {
                    // Release covers cancellation and letting go outside the window too.
                    cx.on_release(move |_, cx| {
                        let _ = workspace.update(cx, |this, cx| this.finish_sidebar_resize(cx));
                    }).detach();
                    SidebarDivider
                })
            })
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .rounded_full()
                    .when(self.w.sidebar_resizing, |el| el.bg(p.brand))
                    .group_hover("sidebar-divider", |s| s.bg(p.brand.opacity(0.6))),
            )
            .into_any_element()
    }

    pub(super) fn sftp_menu_extras(&self) -> MenuExtras {
        MenuExtras {
            rename: self.settings.sftp_menu_rename,
            copy_to: self.settings.sftp_menu_copy_to,
            move_to: self.settings.sftp_menu_move_to,
        }
    }

    /// Give the keyboard to the active Session. The master password popover doesn't hold on
    /// to it: switching Sessions while it's open types into the terminal, not the popover.
    /// On the Settings page the window keeps it: the Session isn't drawn there.
    pub(super) fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        // A dialog the sidebar's keys opened has closed: back to the sidebar.
        if self.w.nav.after_dialog.take() && !self.modal_open(cx) {
            window.focus(&self.w.nav.focus, cx);
            return;
        }
        if let Some(entry) = self.active_entry().filter(|_| self.w.page == Page::Sessions) {
            // A question of its connection's (a Host Key, a password) first.
            let asks = entry.ui.view.terminal().is_some_and(|view| view.read(cx).has_prompt());
            // A Files Session's browser once connected; before that, its connection log.
            if !asks && let Some(browser) = entry.ui.browsing(entry.status(), cx).cloned() {
                let handle = browser.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                return;
            }
            // The open question's field if it has one, else the terminal or desktop.
            match &entry.ui.view {
                SessionView::Terminal(view) => view.update(cx, |view, cx| view.focus_prompt(window, cx)),
                SessionView::Desktop(view) => view.update(cx, |view, cx| view.focus_prompt(window, cx)),
            }
        } else {
            window.focus(&self.w.focus, cx);
        }
    }

    /// Session `id`'s file browser took the place of its connection log: the keyboard goes along,
    /// unless it is elsewhere by now (a dialog, the sidebar, the Settings page).
    fn focus_browser(&self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        let in_log = entry.ui.view.terminal().is_some_and(|view| view.read(cx).focus_handle(cx).contains_focused(window, cx));
        if (in_log || self.w.focus.is_focused(window)) && !self.modal_open(cx) {
            self.focus_active(window, cx);
        }
    }

    /// A question (`Overlay::Confirm`) takes the keyboard as it opens: what is typed mustn't
    /// reach the Session behind it, and Tab goes on to its buttons.
    pub(super) fn focus_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = matches!(self.w.overlay, Some(Overlay::Confirm { .. }));
        if open && !self.w.question_open {
            window.focus(&self.w.question, cx);
        }
        self.w.question_open = open;
    }

    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Keep the Vault's pending question visible until it is answered or dismissed.
        if self.modal_open(cx) || self.w.unlock.is_some() {
            return;
        }
        self.w.sidebar_visible = !self.w.sidebar_visible;
        // Pinning a floated-out sidebar keeps it where it is.
        self.w.sidebar_peek = false;
        self.w.sidebar_peek_timer = None;
        if !self.w.sidebar_visible {
            self.transfers.update(cx, |transfers, cx| transfers.close(cx));
        }
        if self.w.page == Page::Sessions {
            self.focus_active(window, cx);
        } else {
            window.focus(&self.w.focus, cx);
        }
        cx.notify();
    }

    /// Expand sidebar on hover: whether the hidden sidebar may float out over the Sessions.
    fn sidebar_can_peek(&self) -> bool {
        self.settings.sidebar_auto_hide && !self.w.sidebar_visible && self.w.page == Page::Sessions && self.w.unlock.is_none()
    }

    /// Float the sidebar out at once (`true`), or slide it back once the pointer has been off
    /// it for a moment, so brushing past its edge doesn't close it. A pending change the
    /// other way is canceled; one the same way keeps its timer.
    fn peek_sidebar_later(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.w.sidebar_peek == open {
            self.w.sidebar_peek_timer = None;
            return;
        }
        if open {
            self.set_sidebar_peek(true, window, cx);
            return;
        }
        if self.w.sidebar_peek_timer.as_ref().is_some_and(|(target, _)| *target == open) {
            return;
        }
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(SIDEBAR_PEEK_CLOSE_MS)).await;
            let _ = this.update_entered(cx, |this, window, cx| this.set_sidebar_peek(false, window, cx));
        });
        self.w.sidebar_peek_timer = Some((open, task));
    }

    /// Float the sidebar out or slide it back now.
    fn set_sidebar_peek(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.w.sidebar_peek_timer = None;
        if open == self.w.sidebar_peek || (open && !self.sidebar_can_peek()) {
            return;
        }
        self.w.sidebar_peek = open;
        if open {
            self.w.sidebar_peek_closing = None;
            self.watch_sidebar_peek(window, cx);
        } else {
            self.w.sidebar_peek_watch = None;
            self.transfers.update(cx, |transfers, cx| transfers.close(cx));
            let here = self.w.id;
            self.w.sidebar_peek_closing = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(SIDEBAR_PEEK_OUT_MS)).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(state) = this.state_of(here) {
                        state.sidebar_peek_closing = None;
                    }
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    /// While the sidebar is out, follow the pointer outside the window too (gpui stops
    /// reporting it there). Out through the left edge, the sidebar stays until the pointer is
    /// `SIDEBAR_PEEK_OUTSIDE` past it; out any other way, it slides back as if left inside.
    fn watch_sidebar_peek(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::platform::pointer_in_window(window).is_none() {
            return;
        }
        self.w.sidebar_peek_watch = Some(cx.spawn_in(window, async move |this, cx| {
            // Whether the pointer left through the left edge, once it is outside.
            let mut left_edge: Option<bool> = None;
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let alive = this.update_entered(cx, |this, window, cx| {
                    if !this.w.sidebar_peek {
                        return false;
                    }
                    let Some((x, y)) = crate::platform::pointer_in_window(window) else { return false };
                    let size = window.viewport_size();
                    let (w, h) = (f32::from(size.width), f32::from(size.height));
                    if x >= 0. && x < w && y >= 0. && y < h {
                        left_edge = None;
                        return true;
                    }
                    let through_left = *left_edge.get_or_insert(x < 0. && y >= 0. && y < h);
                    if !through_left {
                        this.sidebar_peek_pointer(f32::MAX, window, cx);
                    } else if x < -SIDEBAR_PEEK_OUTSIDE || y < 0. || y >= h {
                        if this.sidebar_peek_may_close(cx) {
                            this.set_sidebar_peek(false, window, cx);
                        }
                    } else {
                        this.w.sidebar_peek_timer = None;
                    }
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Whether nothing opened from the floated-out sidebar is still in use.
    fn sidebar_peek_may_close(&self, cx: &App) -> bool {
        !cx.has_active_drag() && !self.transfers.read(cx).is_open() && !self.modal_open(cx)
    }

    /// The pointer moved over the Sessions while the sidebar is floated out: slide it back
    /// once the pointer is off it, unless something opened from it is still in use.
    pub(super) fn sidebar_peek_pointer(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.w.sidebar_peek {
            return;
        }
        let right = self.sidebar_width(window) + ISLAND_GAP * 2.;
        if x <= right {
            self.peek_sidebar_later(true, window, cx);
        } else if self.sidebar_peek_may_close(cx) {
            self.peek_sidebar_later(false, window, cx);
        }
    }

    /// The thin strip along the left edge that floats the hidden sidebar out, and the
    /// sidebar itself while it is out. Laid over the Sessions; nothing moves underneath.
    pub(super) fn render_sidebar_peek(&mut self, p: AppPalette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.sidebar_can_peek() {
            self.w.sidebar_peek = false;
            self.w.sidebar_peek_timer = None;
            self.w.sidebar_peek_closing = None;
            self.w.sidebar_peek_watch = None;
            return None;
        }
        let edge = div()
            .id("sidebar-peek-edge")
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(SIDEBAR_PEEK_EDGE))
            .on_hover(cx.listener_in(|this, hovered: &bool, window, cx| {
                if *hovered {
                    this.peek_sidebar_later(true, window, cx);
                }
            }));
        if !self.w.sidebar_peek && self.w.sidebar_peek_closing.is_none() {
            return Some(edge.into_any_element());
        }
        let width = self.sidebar_width(window);
        // Only the panels cover the terminal. An opaque canvas on the padded wrapper
        // paints a solid strip around them (black in dark themes with window blur).
        let mut overlay_palette = p;
        overlay_palette.sidebar.a = 1.;
        let panels = self.render_sidebar(overlay_palette, window, cx);
        let sidebar = div()
                .id("sidebar-peek")
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(width + ISLAND_GAP * 2.))
                .pl(px(ISLAND_GAP))
                .pr(px(ISLAND_GAP))
                .pb(px(ISLAND_GAP))
                .flex()
                .child(panels);
        let full = width + ISLAND_GAP * 2.;
        if !self.w.sidebar_peek {
            // Sliding back: the edge strip under it brings it straight out again.
            let closing = sidebar.with_animation(
                "sidebar-peek-out",
                Animation::new(Duration::from_millis(SIDEBAR_PEEK_OUT_MS)).with_easing(crate::ui::easing::ease),
                move |el, t| el.left(px(-full * t)),
            );
            return Some(div().absolute().inset_0().child(closing).child(edge).into_any_element());
        }
        Some(
            sidebar
                .occlude()
                .on_hover(cx.listener_in(|this, hovered: &bool, window, cx| {
                    if *hovered {
                        this.peek_sidebar_later(true, window, cx);
                    }
                }))
                .with_animation(
                    "sidebar-peek-in",
                    Animation::new(Duration::from_millis(SIDEBAR_PEEK_IN_MS)).with_easing(crate::ui::easing::spring),
                    move |el, t| el.left(px(-full * (1. - t))),
                )
                .into_any_element(),
        )
    }

    pub(super) fn active_entry(&self) -> Option<&SessionEntry> {
        self.sessions.active_entry()
    }

    /// Whether the active Session has a question open (a password, a host key…). It is a
    /// modal: nothing else in the window can be used, and no other dialog opens, until it is
    /// answered. The master password popover is not one: it leaves the window usable.
    pub(super) fn prompt_open(&self, cx: &App) -> bool {
        self.active_entry().is_some_and(|entry| entry.ui.view.has_prompt(cx))
    }

    /// Whether the keyboard is in the master password popover.
    pub(super) fn unlock_focused(&self, window: &Window, cx: &App) -> bool {
        self.w.unlock.as_ref().is_some_and(|state| state.focus.contains_focused(window, cx))
    }

    /// Whether a dialog is up, so the window's shortcuts and other dialogs must wait.
    pub(super) fn modal_open(&self, cx: &App) -> bool {
        self.w.overlay.is_some() || self.prompt_open(cx)
    }

    /// End a Session as the user asked: close or disconnect it now, or ask first (see
    /// `Sessions::ending`). With "Keep sessions after disconnecting" on, closing a live
    /// terminal only disconnects it, keeping its output until closed again; an unexpected
    /// disconnect keeps either kind of Session.
    pub(super) fn end_session(&mut self, id: usize, request: EndRequest, window: &mut Window, cx: &mut Context<Self>) {
        // A dialog is up (the question, perhaps): nothing closes behind it.
        if request != EndRequest::CloseNow && self.modal_open(cx) {
            return;
        }
        let ending = self.sessions.ending(id, request);
        let question = match ending {
            Ending::Disconnect => return self.disconnect_session(id, window, cx),
            Ending::Remove => return self.remove_session(id, window, cx),
            Ending::Nothing => return,
            Ending::Ask(question) => question,
        };
        let Some(name) = self.sessions.get(id).map(|entry| self.sessions.display_name(entry)) else { return };
        self.w.overlay = Some(match question {
            Question::CloseWhilePrinting => Overlay::Confirm {
                title: format!("Close {name}?"),
                body: format!("{name} is still printing output, so a command may be running. Closing the session ends it."),
                action: ConfirmAction::Close(id),
            },
            Question::DisconnectWhilePrinting => Overlay::Confirm {
                title: format!("Disconnect {name}?"),
                body: format!("{name} is still printing output, so a command may be running. Disconnecting ends it; the output so far stays until you close the session."),
                action: ConfirmAction::Disconnect(id),
            },
            Question::CloseDesktopByKey => Overlay::Confirm {
                title: format!("Close {name}?"),
                body: "Closing ends the remote desktop session.".into(),
                action: ConfirmAction::Close(id),
            },
        });
        cx.notify();
    }

    /// Closing the window into the notification area disconnects every Session, unless
    /// that's switched off in Settings. Each keeps its output, to reconnect on return.
    pub(super) fn watch_close_to_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if let Some(mut closes) = self.tray.as_ref().and_then(|tray| tray.closes()) {
            use futures::StreamExt as _;
            cx.spawn_in(window, async move |this, cx| {
                while closes.next().await.is_some() {
                    let closed = this.update_entered(cx, |this, window, cx| {
                        if this.settings.disconnect_on_close_to_tray {
                            this.disconnect_all_sessions(window, cx);
                        }
                    });
                    if closed.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        #[cfg(not(windows))]
        let _ = (window, cx);
    }

    /// Disconnect every live Session, without asking about ones still printing output.
    #[cfg(windows)]
    fn disconnect_all_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let live: Vec<usize> = self.sessions.iter().filter(|s| s.is_live()).map(|s| s.id()).collect();
        for id in live {
            self.disconnect_session(id, window, cx);
        }
    }

    /// End a Session's connection but keep it, with its output, to reconnect or close later.
    pub(super) fn disconnect_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_completion_notification(id);
        let Some(entry) = self.sessions.get(id) else { return };
        if !entry.is_live() {
            return;
        }
        match entry.ui.view.clone() {
            SessionView::Terminal(view) => view.update(cx, |v, cx| {
                v.close();
                v.set_status(Status::Disconnected(crate::session::CLOSED_BY_USER.into()), cx);
            }),
            SessionView::Desktop(view) => view.update(cx, |v, cx| v.end(crate::session::CLOSED_BY_USER, cx)),
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// End a Session (if still connected) and take it out of the sidebar.
    pub(super) fn remove_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_completion_notification(id);
        if !self.sessions.contains(id) {
            return;
        }
        // The other half of a split fills the area; otherwise stay with the item and show
        // another of its Sessions, if it has one.
        if let Some(next) = self.discard_sessions(|s| s.id() == id, cx) {
            self.activate(next, window, cx);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Close all of an item's Sessions, live or dropped, asking once first if any is still
    /// printing output, unless `confirmed`.
    pub(super) fn end_item_sessions(&mut self, key: &ItemKey, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !confirmed && self.modal_open(cx) {
            return;
        }
        match self.sessions.ending_all(key, confirmed) {
            EndingAll::Remove(ids) => ids.into_iter().for_each(|id| self.remove_session(id, window, cx)),
            EndingAll::Ask { printing, count } => {
                let name = self.item_for_key(key).map(|item| item.label().to_string()).unwrap_or_default();
                let printing = if printing == 1 { "One of them is".to_string() } else { format!("{printing} of them are") };
                self.w.overlay = Some(Overlay::Confirm {
                    title: if count == 1 { format!("Close the session of {name}?") } else { format!("Close all {count} sessions of {name}?") },
                    body: format!("{printing} still printing output, so a command may be running. Closing the sessions ends it."),
                    action: ConfirmAction::CloseAll(key.clone()),
                });
                cx.notify();
            }
        }
    }

    /// A sidebar row's × or middle-click on a row with several Sessions: one click closes them
    /// all, so it asks first, unless the user said not to (Settings → General).
    pub(super) fn close_row_sessions(&mut self, key: &ItemKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        let count = self.sessions_of(key).count();
        if !self.settings.confirm_close_all || count < 2 {
            self.end_item_sessions(key, false, window, cx);
            return;
        }
        let name = self.item_for_key(key).map(|item| item.label().to_string()).unwrap_or_default();
        let printing = self.sessions_of(key).filter(|s| s.is_live() && s.busy()).count();
        // Worded as the other closing questions are.
        let body = match printing {
            0 => "Closing them ends each session, and its output is gone.".to_string(),
            1 => "One of them is still printing output, so a command may be running. Closing the sessions ends it.".to_string(),
            n => format!("{n} of them are still printing output, so a command may be running. Closing the sessions ends it."),
        };
        self.w.overlay = Some(Overlay::Confirm {
            title: format!("Close all {count} sessions of {name}?"),
            body,
            action: ConfirmAction::CloseRow { key: key.clone(), dont_ask: false },
        });
        cx.notify();
    }

    /// Ctrl+Tab and Ctrl+Shift+Tab: the next (or previous) of the shown item's open Sessions,
    /// in tab order.
    pub(super) fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.active_entry().map(|e| e.item().clone()) else { return };
        let tabs = self.item_tabs(&item);
        if let Some(next) = self.sessions.cycle(&tabs, forward) {
            self.activate(next, window, cx);
        }
    }

    /// The item of the active Session, for "new session on this item".
    pub(super) fn active_item(&self) -> Option<SidebarItem> {
        self.item_for_key(&self.active_entry()?.item().clone())
    }

    /// The sidebar item a key stands for, if it is still there.
    pub(super) fn item_for_key(&self, key: &ItemKey) -> Option<SidebarItem> {
        match key.clone() {
            ItemKey::Host { project, host } => {
                let project = self.library.project(&project)?;
                if !project.hosts.contains(&host) { return None; }
                Some(SidebarItem::Host { project: Arc::new(project.clone()), host: Arc::new(self.library.host(&host)?.clone()) })
            }
            ItemKey::Shell { project: Some(id), name } => {
                let project = self.library.project(&id)?;
                let shell = project.shells.iter().find(|sh| sh.name == name)?.clone();
                Some(SidebarItem::Shell { project: Some(Arc::new(project.clone())), shell })
            }
            ItemKey::Shell { project: None, name } => self.library.standalone_shells().into_iter()
                .chain(self.orphan_shells()).find(|sh| sh.name == name)
                .map(|shell| SidebarItem::Shell { project: None, shell }),
            ItemKey::Serial { .. } => self.serial_item(key).map(|port| SidebarItem::Serial(Arc::new(port))),
        }
    }
}

impl Workspace {
    /// The name and "user@address:port" a Files or FTP Session's browser shows, as the
    /// Library has them now (once connected, the browser shows where it signed in).
    pub(super) fn browser_target(&self, id: usize) -> Option<(String, String)> {
        let entry = self.sessions.get(id)?;
        let host_id = entry.kind().host_id()?;
        let ftp = matches!(entry.kind(), SessionKind::Ftp { .. });
        Some(match entry.project_id().and_then(|p| self.library.resolve(p, host_id)) {
            Some(r) if ftp => (r.name.clone(), self.ftp_target(host_id)),
            Some(r) => {
                let user = r.user.clone().map(|u| format!("{u}@")).unwrap_or_default();
                (r.name.clone(), format!("{user}{}:{}", r.address, r.port))
            }
            None => (entry.label().to_string(), String::new()),
        })
    }

    /// "alice@nas.local:21", or without the user when it is asked: where an FTP Session
    /// connects.
    pub(super) fn ftp_target(&self, host_id: &str) -> String {
        let Some(host) = self.library.host(host_id) else { return String::new() };
        let user = host.ftp_server.user.as_ref().map(|u| format!("{u}@")).unwrap_or_default();
        format!("{user}{}:{}", host.address, host.ftp_server.port)
    }
}
