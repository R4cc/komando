//! Restore tabs on start: the open terminal tabs, and the windows with the tab each showed,
//! are written to `tabs.toml` as they change, and reopened when Komando next starts. A
//! window's place is written with them, and when a window closes or Komando quits.

use super::*;
use crate::model::{OpenTabs, SavedTab, SavedWindow};
use gpui::{WindowBounds, WindowId};

/// The tabs last written for Restore tabs on start, and the `Sessions::revision` they were
/// worked out at (`None`: not yet).
pub(super) struct TabMemory {
    written: OpenTabs,
    revision: Option<u64>,
    /// They changed since and are written soon.
    due: bool,
}

/// How long after a change the tabs are written. Writing them takes a few milliseconds, which would
/// hold up showing the tab switched to, each time.
const WRITE_AFTER: Duration = Duration::from_millis(500);

impl Workspace {
    /// Write the tabs soon when they changed since last written. Called on every frame while
    /// Restore tabs on start is on; the tabs are worked out again only when `Sessions` says
    /// they may have changed.
    pub(super) fn remember_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(memory) = &mut self.tab_memory else { return };
        if memory.due || memory.revision == Some(self.sessions.revision()) {
            return;
        }
        memory.due = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WRITE_AFTER).await;
            let _ = this.update(cx, |this, _| {
                // Quitting wrote them, and closes the windows one by one.
                if !this.quitting {
                    this.write_tabs();
                }
            });
        })
        .detach();
    }

    /// Write the tabs and the windows' places now, when they differ from those last written:
    /// a window closed, or Komando quits.
    pub(super) fn write_tabs(&mut self) {
        let Some(memory) = &self.tab_memory else { return };
        let revision = self.sessions.revision();
        let now = self.saved_tabs();
        if memory.written != now
            && let Err(err) = now.save(&self.data_dir)
        {
            log::warn!("Could not remember the open tabs: {err:#}");
            // Not written: the next change to the tabs tries again.
            if let Some(memory) = &mut self.tab_memory {
                memory.revision = Some(revision);
                memory.due = false;
            }
            return;
        }
        self.tab_memory = Some(TabMemory { written: now, revision: Some(revision), due: false });
    }

    /// The tabs as Restore tabs on start keeps them, with each window's place.
    fn saved_tabs(&self) -> OpenTabs {
        let (mut tabs, windows) = self.sessions.tabs();
        // Hosts that open once the Vault is unlocked, after those open now: closing Komando before
        // that mustn't forget them.
        let mut waiting = Vec::new();
        for (window, job) in &self.pending {
            let Pending::Open { project_id, host_id, protocol, .. } = job else { continue };
            let (project, host) = (project_id.clone(), host_id.clone());
            if !self.library.project(project_id).is_some_and(|p| p.hosts.contains(host_id)) {
                continue;
            }
            let tab = match protocol {
                Protocol::Ssh => SavedTab::Host { project, host },
                Protocol::Sftp => SavedTab::Files { project, host },
                Protocol::Telnet => SavedTab::Telnet { project, host },
                Protocol::Ftp => SavedTab::Ftp { project, host },
                Protocol::Rdp | Protocol::Vnc => continue,
            };
            waiting.push((*window, tabs.tabs.len()));
            tabs.tabs.push(tab);
        }
        let mut kept = Vec::with_capacity(windows.len());
        for (mut saved, id) in std::mem::take(&mut tabs.windows).into_iter().zip(windows) {
            // Every window has a state; one without would have nowhere to reopen.
            if let Some(state) = self.states().find(|state| state.id == id) {
                windows::save_bounds(state.window_bounds, &mut saved);
                // A window that shows nothing until its Host opens.
                saved.active = saved.active.or_else(|| waiting.iter().find(|(window, _)| *window == id).map(|(_, tab)| *tab));
                kept.push(saved);
            }
        }
        tabs.windows = kept;
        tabs
    }

    /// Settings → General → On launch: save what opens at start, and turn tab memory on or off.
    pub(super) fn set_on_launch(&mut self, on_launch: crate::model::OnLaunch, cx: &mut Context<Self>) {
        if self.settings.on_launch == on_launch {
            return;
        }
        let was_restore = self.settings.restores_tabs();
        let on = on_launch == crate::model::OnLaunch::RestoreTabs;
        self.settings.on_launch = on_launch;
        self.save_settings(cx);
        // Not looked at at start when Restore last tabs was off then.
        if on && !self.tabs_held && OpenTabs::written_by_newer(&self.data_dir) {
            self.tabs_held = true;
            self.show_toast(
                "A newer version of Komando saved your open tabs, so they won't be remembered here. Update Komando to remember them again.".to_string(),
                cx,
            );
        }
        if self.tabs_held {
            // Still the only copy of what it holds.
        } else if on {
            // Differs from any real set of tabs, so the next frame writes them.
            let differs = OpenTabs { active: Some(usize::MAX), ..OpenTabs::default() };
            self.tab_memory = Some(TabMemory { written: differs, revision: None, due: false });
        } else if was_restore || self.tab_memory.is_some() {
            self.tab_memory = None;
            if let Err(err) = OpenTabs::clear(&self.data_dir) {
                log::warn!("Could not forget the open tabs: {err:#}");
            }
        }
        cx.notify();
    }

    /// The item On launch opens was renamed, or moved to another Project: it still opens it.
    pub(super) fn move_on_launch(&mut self, old: &ItemKey, new: &ItemKey, cx: &mut Context<Self>) {
        use crate::model::OnLaunch;
        let moved = match (&self.settings.on_launch, old, new) {
            (OnLaunch::Shell { project, shell }, ItemKey::Shell { project: from, name }, ItemKey::Shell { project: to, name: renamed })
                if project == from && shell == name =>
            {
                OnLaunch::Shell { project: to.clone(), shell: renamed.clone() }
            }
            (OnLaunch::Host { project, host, protocol }, ItemKey::Host { project: from, host: id }, ItemKey::Host { project: to, .. })
                if project == from && host == id =>
            {
                OnLaunch::Host { project: to.clone(), host: host.clone(), protocol: *protocol }
            }
            _ => return,
        };
        if moved != self.settings.on_launch {
            self.settings.on_launch = moved;
            self.save_settings(cx);
        }
    }

    /// Open the single Session picked in Settings → General → On launch.
    pub(super) fn open_on_launch(&mut self, target: crate::model::OnLaunch, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            crate::model::OnLaunch::Shell { project, shell } => {
                let found = match &project {
                    None => self.library.find_standalone_shell(&shell),
                    Some(project_id) => self
                        .library
                        .project(project_id)
                        .and_then(|p| p.shells.iter().find(|s| s.name == shell))
                        .cloned(),
                };
                match found {
                    Some(shell) => {
                        if let Some(project_id) = &project {
                            self.set_project_collapsed(project_id, false, cx);
                        }
                        self.open_local(project, shell, window, cx);
                    }
                    None => self.show_toast("Your startup session couldn't be opened: the shell is no longer saved.".to_string(), cx),
                }
            }
            crate::model::OnLaunch::Host { project, host, protocol } => {
                let exists = self.library.project(&project).is_some_and(|p| p.hosts.contains(&host));
                let missing_offer = match exists.then(|| self.library.host(&host)).flatten() {
                    None => {
                        self.show_toast("Your startup session couldn't be opened: the host is no longer saved.".to_string(), cx);
                        return;
                    }
                    Some(saved) => (!saved.offers(protocol)).then(|| saved.name.clone()),
                };
                if crate::policy::current().blocks(protocol) {
                    let what = protocol.session_label();
                    self.show_toast(format!("Your startup session couldn't be opened: {what} is turned off by policy."), cx);
                    return;
                }
                if let Some(name) = missing_offer {
                    let what = protocol.session_label();
                    self.show_toast(
                        format!("{name} doesn't offer {what} any more. Switch it on in Edit host… → Sessions."),
                        cx,
                    );
                    return;
                }
                self.set_project_collapsed(&project, false, cx);
                match protocol {
                    Protocol::Ssh => self.open_host(&project, &host, window, cx),
                    Protocol::Sftp => self.open_files(&project, &host, window, cx),
                    Protocol::Telnet => self.open_telnet(&project, &host, window, cx),
                    Protocol::Ftp => self.open_ftp(&project, &host, window, cx),
                    Protocol::Rdp | Protocol::Vnc => self.open_desktop(&project, &host, protocol, window, cx),
                }
            }
            crate::model::OnLaunch::Nothing | crate::model::OnLaunch::RestoreTabs => {}
        }
    }

    /// Reopen the tabs saved when Komando last closed (`saved`, read at start), and the
    /// windows that showed them: this one is the first, already where it was (see
    /// `first_window_bounds`), and the others open where they were. Tabs are shared by every
    /// window, so all of them open here, then each window shows the one it showed. Hosts that
    /// sign in from the Vault wait for it to be unlocked, as when opened from the sidebar.
    ///
    /// When more than two tabs are restored, batches of two are opened across frames so a slow
    /// PC stays responsive and paints the window instead of stalling while spawning many shells.
    pub(super) fn restore_tabs(
        &mut self,
        saved: (OpenTabs, Option<Unreadable>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const RESTORE_BATCH: usize = 2;
        const RESTORE_YIELD: Duration = Duration::from_millis(16);

        let (saved, unreadable) = saved;
        if let Some(unreadable) = unreadable {
            self.show_toast(unreadable.message, cx);
            // Still the only copy of what it holds: don't save over it this run.
            if unreadable.in_place.is_some() {
                self.tab_memory = None;
                self.tabs_held = true;
                return;
            }
        }
        let items = self.sidebar_items();
        let total = saved.tabs.len();
        let mut missing = 0;
        // The Session each tab reopened as, and what waits for the Vault to open it.
        let mut opened: Vec<Option<usize>> = Vec::with_capacity(total);
        let mut waiting: Vec<Option<(String, String, Protocol)>> = Vec::with_capacity(total);
        let initial = total.min(RESTORE_BATCH);
        for tab in &saved.tabs[..initial] {
            self.restore_one_tab(tab, &items, &mut missing, &mut opened, &mut waiting, window, cx);
        }
        if total <= RESTORE_BATCH {
            self.finish_restore_tabs(saved, opened, waiting, missing, window, cx);
            return;
        }
        // Show progress right away, then open the remaining tabs in small batches.
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut next = initial;
            while next < total {
                cx.background_executor().timer(RESTORE_YIELD).await;
                let end = (next + RESTORE_BATCH).min(total);
                let ok = this.update_entered(cx, |this, window, cx| {
                    for tab in &saved.tabs[next..end] {
                        this.restore_one_tab(tab, &items, &mut missing, &mut opened, &mut waiting, window, cx);
                    }
                    if end == total {
                        this.finish_restore_tabs(saved.clone(), opened.clone(), waiting.clone(), missing, window, cx);
                    } else {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    return;
                }
                next = end;
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn restore_one_tab(
        &mut self,
        tab: &SavedTab,
        items: &[SidebarItem],
        missing: &mut usize,
        opened: &mut Vec<Option<usize>>,
        waiting: &mut Vec<Option<(String, String, Protocol)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (key, protocol) = match tab {
            SavedTab::Host { project, host } => (ItemKey::Host { project: project.clone(), host: host.clone() }, Protocol::Ssh),
            SavedTab::Files { project, host } => (ItemKey::Host { project: project.clone(), host: host.clone() }, Protocol::Sftp),
            SavedTab::Telnet { project, host } => {
                (ItemKey::Host { project: project.clone(), host: host.clone() }, Protocol::Telnet)
            }
            SavedTab::Ftp { project, host } => (ItemKey::Host { project: project.clone(), host: host.clone() }, Protocol::Ftp),
            SavedTab::Shell { project, shell } => (ItemKey::Shell { project: project.clone(), name: shell.clone() }, Protocol::Ssh),
        };
        let (sessions, pending) = (self.sessions.len(), self.pending.len());
        match items.iter().find(|item| item.key() == key).cloned() {
            None => *missing += 1,
            // What it was, whatever the Host opens with now.
            Some(SidebarItem::Host { project, host }) => match protocol {
                Protocol::Sftp => self.open_files(&project.id, &host.id, window, cx),
                Protocol::Telnet => self.open_telnet(&project.id, &host.id, window, cx),
                Protocol::Ftp => self.open_ftp(&project.id, &host.id, window, cx),
                _ => self.open_host(&project.id, &host.id, window, cx),
            },
            Some(SidebarItem::Shell { project, shell }) => self.open_local(project.map(|p| p.id.clone()), shell, window, cx),
            // Never saved (see `Sessions::tabs`).
            Some(SidebarItem::Serial(_)) => {}
        }
        // Not yet open when waiting for the Vault.
        let session = (self.sessions.len() > sessions).then(|| self.sessions.iter().last().map(|s| s.id())).flatten();
        let waits = match self.pending.last().filter(|_| self.pending.len() > pending) {
            Some((_, Pending::Open { project_id, host_id, protocol, .. })) => {
                Some((project_id.clone(), host_id.clone(), *protocol))
            }
            _ => None,
        };
        opened.push(session);
        waiting.push(waits);
    }

    fn finish_restore_tabs(
        &mut self,
        saved: OpenTabs,
        opened: Vec<Option<usize>>,
        waiting: Vec<Option<(String, String, Protocol)>>,
        missing: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut windows = saved.windows.iter();
        match windows.next() {
            Some(first) => self.show_saved(first, &opened, window, cx),
            // Saved before windows were: its one window shows the tab it showed, or the first.
            None => {
                let active = saved.active.and_then(|index| opened.get(index).copied().flatten());
                if let Some(id) = active.or_else(|| self.sessions.iter().next().map(|s| s.id())) {
                    self.activate(id, window, cx);
                }
            }
        }
        // The others, each where it was, or else a little below and to the right of the one
        // before it, as a new window opens.
        let displays = windows::display_bounds(cx);
        let display = window.display(cx).map(|display| display.bounds());
        let mut previous = window.window_bounds().get_bounds();
        let first = self.w.id;
        for saved in windows {
            let bounds = windows::restored_bounds(saved, &displays)
                .unwrap_or_else(|| WindowBounds::Windowed(windows::next_to(previous, None, display)));
            previous = bounds.get_bounds();
            let wait = saved.active.and_then(|index| waiting.get(index).cloned().flatten());
            let (saved, opened) = (saved.clone(), opened.clone());
            let show = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                this.show_saved(&saved, &opened, window, cx);
                if let Some(wait) = wait {
                    this.wait_here(first, wait, window, cx);
                }
            };
            self.open_window_with(bounds, show, |_, _, _| {}, None, cx);
        }
        if saved.windows.len() > 1 {
            // Each opens in front: this one, the window Komando was started in, goes back
            // there once they have.
            self.defer_in_window(first, cx, |_, window, _| window.activate_window());
        }
        if missing > 0 {
            let tabs = crate::ui::widgets::plural(missing, "tab");
            self.show_toast(format!("{tabs} couldn't be reopened: the host or shell is no longer saved."), cx);
        }
        self.tab_memory = Some(TabMemory { written: self.saved_tabs(), revision: Some(self.sessions.revision()), due: false });
        cx.notify();
    }

    /// Show in this window what `saved` showed: its split, and its tab. A tab that couldn't be
    /// reopened leaves it showing nothing.
    fn show_saved(&mut self, saved: &SavedWindow, opened: &[Option<usize>], window: &mut Window, cx: &mut Context<Self>) {
        let session = |index: usize| opened.get(index).copied().flatten();
        if let Some(split) = saved.split
            && let (Some(left), Some(right)) = (session(split.left), session(split.right))
        {
            self.sessions.restore_split(left, right, split.ratio);
        }
        match saved.active.and_then(session) {
            Some(id) => self.activate(id, window, cx),
            // Not the tab opened last, which may be another window's (it would show as shown
            // there).
            None => {
                self.sessions.show_nothing();
                self.sync_split_views(cx);
            }
        }
    }

    /// The tab this window shows waits for the Vault, asked for in window `first` while the
    /// tabs reopened there: it opens here once unlocked, and this window asks for the master
    /// password. `first` no longer asks if nothing of its own waits.
    fn wait_here(
        &mut self,
        first: WindowId,
        (project, host, protocol): (String, String, Protocol),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.w.id;
        let job = self.pending.iter_mut().find(|(asked_in, job)| {
            *asked_in == first
                && matches!(job, Pending::Open { project_id, host_id, protocol: waits, .. }
                    if *project_id == project && *host_id == host && *waits == protocol)
        });
        let Some((asked_in, Pending::Open { shown, .. })) = job else { return };
        *asked_in = here;
        // Nothing is shown here while it waits, so its row stands selected.
        *shown = None;
        if !self.pending.iter().any(|(asked_in, _)| *asked_in == first)
            && let Some(state) = self.state_of(first)
        {
            state.unlock = None;
        }
        self.show_unlock("", window, cx);
    }
}
