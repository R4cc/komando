//! Restore tabs on start: the main window's terminal tabs are written to `tabs.toml` as they
//! change, and reopened when Komando next starts.

use super::*;
use crate::model::{OpenTabs, SavedTab};

/// The tabs last written for Restore tabs on start, and the `Sessions::revision` they were
/// worked out at (`None`: not yet).
pub(super) struct TabMemory {
    written: OpenTabs,
    revision: Option<u64>,
}

impl Workspace {
    /// Write the tabs when they changed since last written. Called on every frame while
    /// Restore tabs on start is on; the tabs are worked out again only when `Sessions` says
    /// they may have changed.
    pub(super) fn remember_tabs(&mut self) {
        let Some(memory) = &self.tab_memory else { return };
        let revision = self.sessions.revision();
        if memory.revision == Some(revision) {
            return;
        }
        let now = self.sessions.tabs();
        if memory.written != now
            && let Err(err) = now.save(&self.data_dir)
        {
            log::warn!("Could not remember the open tabs: {err:#}");
            // Not written: the next change to the tabs tries again.
            if let Some(memory) = &mut self.tab_memory {
                memory.revision = Some(revision);
            }
            return;
        }
        self.tab_memory = Some(TabMemory { written: now, revision: Some(revision) });
    }

    /// The Settings switch: on starts remembering from the tabs open now; off forgets them.
    pub(super) fn set_restore_tabs(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.restore_tabs = on;
        self.save_settings(cx);
        // Not looked at at start when the switch was off then.
        if !self.tabs_held && OpenTabs::written_by_newer(&self.data_dir) {
            self.tabs_held = true;
            self.show_toast(
                format!("A newer version of Komando saved {}. Open tabs won't be remembered, so it isn't replaced. Update Komando to remember them again.", OpenTabs::FILE),
                cx,
            );
        }
        if self.tabs_held {
            // Still the only copy of what it holds.
        } else if on {
            // Differs from any real set of tabs, so the next frame writes them.
            self.tab_memory = Some(TabMemory { written: OpenTabs { tabs: vec![], active: Some(usize::MAX) }, revision: None });
        } else {
            self.tab_memory = None;
            if let Err(err) = OpenTabs::clear(&self.data_dir) {
                log::warn!("Could not forget the open tabs: {err:#}");
            }
        }
        cx.notify();
    }

    /// Reopen the tabs saved when Komando last closed. Hosts that sign in from the Vault
    /// wait for it to be unlocked, as when opened from the sidebar.
    pub(super) fn restore_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (saved, unreadable) = OpenTabs::load(&self.data_dir);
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
        let mut missing = 0;
        let mut active = None;
        for (index, tab) in saved.tabs.iter().enumerate() {
            let (key, name, protocol) = match tab {
                SavedTab::Host { project, host, name } => {
                    (ItemKey::Host { project: project.clone(), host: host.clone() }, name, Protocol::Ssh)
                }
                SavedTab::Files { project, host, name } => {
                    (ItemKey::Host { project: project.clone(), host: host.clone() }, name, Protocol::Sftp)
                }
                SavedTab::Telnet { project, host, name } => {
                    (ItemKey::Host { project: project.clone(), host: host.clone() }, name, Protocol::Telnet)
                }
                SavedTab::Ftp { project, host, name } => {
                    (ItemKey::Host { project: project.clone(), host: host.clone() }, name, Protocol::Ftp)
                }
                SavedTab::Shell { project, shell, name } => {
                    (ItemKey::Shell { project: project.clone(), name: shell.clone() }, name, Protocol::Ssh)
                }
            };
            let Some(item) = items.iter().find(|item| item.key() == key).cloned() else {
                missing += 1;
                continue;
            };
            let before = self.sessions.len();
            match item {
                // What it was, whatever the Host opens with now.
                SidebarItem::Host { project, host } => match protocol {
                    Protocol::Sftp => self.open_files(&project.id, &host.id, window, cx),
                    Protocol::Telnet => self.open_telnet(&project.id, &host.id, window, cx),
                    Protocol::Ftp => self.open_ftp(&project.id, &host.id, window, cx),
                    _ => self.open_host(&project.id, &host.id, window, cx),
                },
                SidebarItem::Shell { project, shell } => self.open_local(project.map(|p| p.id.clone()), shell, window, cx),
                // Never saved (see `Sessions::tabs`).
                SidebarItem::Serial(_) => {}
            }
            // Not yet open when waiting for the Vault: that tab comes back without its name.
            if self.sessions.len() > before
                && let Some(id) = self.sessions.iter().last().map(|s| s.id())
            {
                self.sessions.set_name(id, name.clone().map(SharedString::from));
                if saved.active == Some(index) {
                    active = Some(id);
                }
            }
        }
        if let Some(id) = active.or_else(|| self.sessions.iter().next().map(|s| s.id())) {
            self.activate(id, window, cx);
        }
        if missing > 0 {
            let tabs = crate::ui::widgets::plural(missing, "tab");
            self.show_toast(format!("{tabs} couldn't be reopened: the host or shell is no longer saved."), cx);
        }
        self.tab_memory = Some(TabMemory { written: self.sessions.tabs(), revision: Some(self.sessions.revision()) });
        cx.notify();
    }
}
