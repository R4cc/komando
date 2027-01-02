//! Remote Desktop Sessions: opening a Host's RDP or VNC desktop, connecting it (straight or
//! through the Host's SSH Session), and the title bar's actions on a desktop.

use gpui::{AnyElement, ClickEvent, Context, Entity, Subscription, Window, prelude::*};
use zeroize::Zeroizing;

use super::sessions::EndRequest;
use super::windows::EnterWindow;
use super::{ItemKey, Pending, SessionEntry, SessionKind, SessionParts, SessionView, Workspace, strip_action_untipped};
use crate::desktop::{self, Route, Target};
use crate::model::Protocol;
use crate::session::Status;
use crate::theme::AppPalette;
use crate::ui::desktop_view::{DesktopView, DesktopViewEvent};
use crate::vault::{Credential, Secret};

impl Workspace {
    /// Show a Host's Remote Desktop: its Session if it has one (reconnecting it if it ended),
    /// or a new one.
    pub(super) fn open_desktop(
        &mut self,
        project_id: &str,
        host_id: &str,
        protocol: Protocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = ItemKey::Host { project: project_id.to_string(), host: host_id.to_string() };
        let existing = self.sessions.iter().find(|s| *s.item() == item && desktop_protocol(s) == Some(protocol));
        if let Some((id, live)) = existing.map(|s| (s.id(), s.is_live())) {
            self.activate(id, window, cx);
            if !live {
                self.connect_desktop(id, window, cx);
            }
            return;
        }
        let Some(host) = self.library.host(host_id) else { return };
        if host.desktop(protocol).is_none() {
            return;
        }
        let id = self.add_desktop_session(item, project_id, host_id, protocol, window, cx);
        self.connect_desktop(id, window, cx);
    }

    fn add_desktop_session(
        &mut self,
        item: ItemKey,
        project_id: &str,
        host_id: &str,
        protocol: Protocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let name = self.library.host(host_id).map(|h| h.name.clone()).unwrap_or_default();
        let target = self.desktop_target(project_id, host_id, protocol);
        self.set_project_collapsed(project_id, false, cx);
        let kind = SessionKind::Desktop { host_id: host_id.to_string(), protocol };
        let host = host_id.to_string();
        let id = self.sessions.add(item.clone(), kind, &name, |id, label| {
            let view = cx.new(|cx| DesktopView::new(protocol, name.clone().into(), target.into(), window, cx));
            let sub = Self::subscribe_desktop(id, &view, host.clone(), protocol, window, cx);
            SessionParts::new(SessionView::Desktop(view), label, sub, window)
        });
        self.activate(id, window, cx);
        id
    }

    /// The Workspace's subscription to a desktop's view, in the window it is shown in.
    pub(super) fn subscribe_desktop(
        id: usize,
        view: &Entity<DesktopView>,
        host: String,
        protocol: Protocol,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_entered(view, window, move |this, view, event: &DesktopViewEvent, window, cx| match event {
            DesktopViewEvent::Changed => {
                let status = view.read(cx).status.clone();
                this.sessions.set_status(id, status);
                cx.notify();
            }
            DesktopViewEvent::Remember { user, password, endpoint } => {
                this.remember_desktop_password(&host, protocol, user.clone(), password.clone(), endpoint.clone(), window, cx)
            }
            DesktopViewEvent::Reconnect => this.connect_desktop(id, window, cx),
            DesktopViewEvent::EditHost => this.open_edit_host(this.project_of(id), host.clone(), window, cx),
            DesktopViewEvent::OpenSsh => this.show_terminal_of(&this.project_of(id), &host, window, cx),
            DesktopViewEvent::MoveToNewWindow => {
                // Finish the emitting view's update before moving it to another window.
                let ws = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    let _ = ws.update(cx, |this, cx| {
                        this.enter(window, cx);
                        this.move_to_new_window(id, None, window, cx);
                    });
                });
            }
            DesktopViewEvent::Options { reconnect } => {
                let options = view.read(cx).options;
                this.save_viewer_options(&host, protocol, options, cx);
                let live = this.sessions.get(id).is_some_and(|s| s.is_live());
                if *reconnect && live {
                    this.connect_desktop(id, window, cx);
                }
            }
        })
    }

    /// The Project Session `id` is in now: its Host may have moved to another since it opened.
    pub(super) fn project_of(&self, id: usize) -> String {
        self.sessions.get(id).and_then(|s| s.project_id()).unwrap_or_default().to_string()
    }

    /// "10.0.4.21:3389", or "port 5900 through SSH".
    pub(super) fn desktop_target(&self, project_id: &str, host_id: &str, protocol: Protocol) -> String {
        let Some(host) = self.library.host(host_id) else { return String::new() };
        let Some(desktop) = host.desktop(protocol) else { return String::new() };
        let user = match protocol {
            Protocol::Rdp => desktop
                .user
                .clone()
                .or_else(|| self.library.resolve(project_id, host_id).and_then(|r| r.user))
                .map(|u| format!("{u}@"))
                .unwrap_or_default(),
            _ => String::new(),
        };
        if desktop.through_ssh {
            format!("{user}{}:{} through SSH", host.address, desktop.port)
        } else {
            format!("{user}{}:{}", host.address, desktop.port)
        }
    }

    /// Connect (or reconnect) a Remote Desktop Session, unlocking the Vault first when its
    /// password is saved there.
    pub(super) fn connect_desktop(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.connect_desktop_with(id, true, window, cx);
    }

    /// The Vault stayed locked: connect anyway, and the desktop asks for the password.
    pub(super) fn connect_desktop_without_vault(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.connect_desktop_with(id, false, window, cx);
    }

    fn connect_desktop_with(&mut self, id: usize, use_vault: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        let (SessionKind::Desktop { host_id, protocol }, Some(view)) = (entry.kind().clone(), entry.ui.view.desktop().cloned()) else {
            return;
        };
        let project_id = entry.project_id().unwrap_or_default().to_string();
        let Some(host) = self.library.host(&host_id).cloned() else {
            return view.update(cx, |v, cx| v.end("This host is no longer saved.", cx));
        };
        let Some(remote) = host.desktop(protocol).cloned() else {
            let reason = format!("{} no longer has a {} remote desktop.", host.name, protocol.label());
            return view.update(cx, |v, cx| v.end(&reason, cx));
        };
        if use_vault && remote.credential.is_some() && self.vault.is_none() {
            // Clicked again while the prompt is up: connect once, not twice.
            if !self.pending.iter().any(|(_, job)| matches!(job, Pending::Desktop { session } if *session == id)) {
                self.pending.push((self.w.id, Pending::Desktop { session: id }));
            }
            // Not "Connecting…": nothing connects until the vault is unlocked or skipped.
            view.update(cx, |v, cx| v.wait_for_vault(cx));
            // Opening the desktop says why, so the popover doesn't.
            self.show_unlock("", window, cx);
            return;
        }
        let password = remote.credential.as_deref().and_then(|c| self.vault.as_ref()?.get(c)).and_then(|c| match &c.secret {
            Secret::Password { password } => Some(Zeroizing::new(password.clone())),
            Secret::PrivateKey { .. } => None,
        });
        let resolved = self.library.resolve(&project_id, &host_id);
        let user = match protocol {
            Protocol::Rdp => remote.user.clone().or_else(|| resolved.and_then(|r| r.user)),
            _ => None,
        };
        let route = if remote.through_ssh {
            let sink = self
                .sessions
                .iter()
                // The Host's SSH connection in any of its Projects (a Host can be in several):
                // its terminal's, or its files'.
                .filter(|s| {
                    matches!(s.kind(), SessionKind::Ssh { host_id: h } | SessionKind::Files { host_id: h } if *h == host_id)
                        && matches!(s.status(), Status::Connected)
                })
                .find_map(|s| s.ui.view.terminal()?.read(cx).sink());
            match sink {
                Some(sink) => Route::Ssh { sink, port: remote.port },
                None => {
                    let reason =
                        format!("This remote desktop goes through {}'s SSH session. Connect it, and the desktop follows.", host.name);
                    return view.update(cx, |v, cx| v.wait_for_ssh(&reason, cx));
                }
            }
        } else {
            Route::Direct { address: host.address.clone(), port: remote.port }
        };
        let (width, height, scale_percent) = view.read(cx).desired_size(window);
        let target = Target {
            protocol,
            address: host.address.clone(),
            port: remote.port,
            route,
            user,
            domain: remote.domain.clone(),
            password,
            size: (width, height),
            scale_percent,
            shared: self.settings.vnc_shared,
            quality: remote.viewer.quality,
            clipboard: remote.viewer.shares_clipboard(),
            certificates: self.data_dir.join(desktop::trust::FILE),
        };
        let fit = remote.viewer.match_window.unwrap_or(self.settings.rdp_fit_desktop);
        let options = remote.viewer;
        let label = self.desktop_target(&project_id, &host_id, protocol);
        view.update(cx, |v, cx| {
            v.fit_desktop = fit;
            v.set_options(options, cx);
            v.target = label.into();
            v.connect(target, cx);
        });
    }

    /// A Host's SSH connection (its terminal's or its files') just connected: its Remote
    /// Desktops waiting to go through it connect now. If one was asked for from its own pane,
    /// it comes back into view.
    pub(super) fn ssh_connected(&mut self, ssh_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        // By Host, not sidebar item: the desktop may be under the Host in another Project.
        let Some(SessionKind::Ssh { host_id } | SessionKind::Files { host_id }) = self.sessions.get(ssh_id).map(|s| s.kind().clone()) else {
            return;
        };
        let waiting: Vec<usize> = self
            .sessions
            .iter()
            .filter(|s| matches!(s.kind(), SessionKind::Desktop { host_id: h, .. } if *h == host_id))
            .filter(|s| s.ui.view.desktop().is_some_and(|v| v.read(cx).waiting_for_ssh))
            .map(|s| s.id())
            .collect();
        for &id in &waiting {
            self.connect_desktop(id, window, cx);
        }
        if let [id] = waiting[..]
            && self.sessions.active() == Some(ssh_id)
        {
            self.activate(id, window, cx);
        }
    }

    /// Show a Host's SSH connection for its desktop to go through: its terminal (the last
    /// shown, reconnecting it if it ended, or a new one), or its files when it has no terminal.
    pub(super) fn show_terminal_of(&mut self, project_id: &str, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let item = ItemKey::Host { project: project_id.to_string(), host: host_id.to_string() };
        let terminal = self.library.host(host_id).is_none_or(|h| h.offers(Protocol::Ssh));
        let kind = if terminal { Protocol::Ssh } else { Protocol::Sftp };
        let last = self.sessions.last_shown(&item).filter(|id| self.sessions.get(*id).is_some_and(|s| s.protocol() == kind));
        match last {
            Some(id) => self.show_session(id, window, cx),
            None => self.open_kind(project_id, host_id, kind, false, window, cx),
        }
    }

    /// Keep a desktop's toolbar options for its Host.
    fn save_viewer_options(&mut self, host_id: &str, protocol: Protocol, options: crate::model::ViewerOptions, cx: &mut Context<Self>) {
        let Some(index) = self.library.hosts.iter().position(|h| h.id == host_id) else { return };
        let Some(remote) = self.library.hosts[index].desktop_mut(protocol) else { return };
        if remote.viewer == options {
            return;
        }
        let before = remote.viewer;
        remote.viewer = options;
        if let Err(err) = self.save_library(&self.library) {
            if let Some(remote) = self.library.hosts[index].desktop_mut(protocol) {
                remote.viewer = before;
            }
            self.show_toast(format!("Couldn't save the desktop's options: {err:#}"), cx);
        }
    }

    /// Where a Host's Remote Desktop connects: its address and port, and whether through SSH.
    pub(super) fn desktop_endpoint(&self, host_id: &str, protocol: Protocol) -> Option<String> {
        let host = self.library.host(host_id)?;
        let remote = host.desktop(protocol)?;
        Some(format!("{}:{}{}", host.address, remote.port, if remote.through_ssh { " via SSH" } else { "" }))
    }

    #[allow(clippy::too_many_arguments)]
    fn remember_desktop_password(
        &mut self,
        host_id: &str,
        protocol: Protocol,
        user: Option<String>,
        password: Zeroizing<String>,
        endpoint: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if endpoint.is_none() || self.desktop_endpoint(host_id, protocol) != endpoint {
            self.show_toast("The password wasn't saved: the remote desktop's address changed since it signed in.", cx);
            return;
        }
        if self.vault.is_some() {
            return self.save_desktop_password(host_id, protocol, user, password, cx);
        }
        let name = self.library.host(host_id).map(|h| h.name.clone()).unwrap_or_default();
        self.pending.push((self.w.id, Pending::SaveDesktop { host_id: host_id.to_string(), protocol, user, password, endpoint }));
        self.show_unlock(format!("To remember the password for {name}'s remote desktop, Komando saves it in your vault."), window, cx);
    }

    /// Save a Remote Desktop's password in the Vault (in place of the one it had), and for RDP
    /// the account it signed in with.
    pub(super) fn save_desktop_password(
        &mut self,
        host_id: &str,
        protocol: Protocol,
        user: Option<String>,
        mut password: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.library.hosts.iter().position(|h| h.id == host_id) else { return };
        let Some(remote) = self.library.hosts[index].desktop(protocol).cloned() else { return };
        let Some(vault) = self.vault.as_mut() else { return };
        let host = &self.library.hosts[index];
        let label = match &user {
            Some(user) => format!("{user}@{} ({})", host.name, protocol.label()),
            None => format!("{} ({})", host.name, protocol.label()),
        };
        let credential = Credential { label, secret: Secret::Password { password: std::mem::take(&mut *password) } };
        // Another account's password goes into a Credential of its own: replaced in place, a
        // failed Library save would leave the old account with the new password.
        let new_account = protocol == Protocol::Rdp && user.is_some() && user != remote.user;
        let (result, added) = match &remote.credential {
            // One deleted from the Vault (with the Library not updated) gets a new one.
            Some(id) if !new_account && vault.get(id).is_some() => (vault.replace(id, credential).map(|_| id.clone()), false),
            _ => (vault.add(credential), true),
        };
        let credential_id = match result {
            Ok(id) => id,
            Err(err) => return self.show_toast(format!("Couldn't save the password: {err:#}"), cx),
        };
        let before = self.library.clone();
        if let Some(remote) = self.library.hosts[index].desktop_mut(protocol) {
            remote.credential = Some(credential_id.clone());
            // A successful retry may use a different account from the saved one.
            if protocol == Protocol::Rdp && user.is_some() {
                remote.user = user;
            }
        }
        if !added && self.library == before {
            return self.show_toast("Password saved to the vault.", cx);
        }
        match self.save_library(&self.library) {
            Ok(()) => {
                // The old account's Credential, unless something else still uses it.
                if let Some(old) = remote.credential.filter(|old| *old != credential_id) {
                    self.forget_unused_credentials([old]);
                }
                self.show_toast("Password saved to the vault.", cx)
            }
            Err(err) => {
                self.library = before;
                if added && let Some(vault) = self.vault.as_mut() {
                    let _ = vault.remove(&credential_id);
                }
                self.show_toast(format!("Couldn't save the password: {err:#}"), cx);
            }
        }
    }

    /// The title bar's actions on a Remote Desktop, as a terminal's: Disconnect while live, and
    /// Reconnect, both icons in places of their own, so the bar keeps its layout as the desktop
    /// connects and drops. Its own window, keys, scaling and quality are in the desktop's own
    /// toolbar; moving between a Host's terminal and its desktops is done from its tabs.
    pub(super) fn desktop_strip_buttons(&self, entry: &SessionEntry, p: AppPalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if desktop_protocol(entry).is_none() {
            return vec![];
        }
        let id = entry.id();
        let live = entry.is_live();
        let failed = entry.failed();
        let disconnect = match live {
            true => strip_action_untipped("desktop-disconnect", "unplug", "Disconnect", false, p)
                .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Disconnect").build(window, cx))
                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.end_session(id, EndRequest::Disconnect, window, cx)))
                .into_any_element(),
            false => gpui::div().flex_shrink_0().size(gpui::px(26.)).into_any_element(),
        };
        // Connecting again ends a live connection first (see `DesktopView::connect`).
        let reconnect = strip_action_untipped("desktop-reconnect", "refresh-cw", "Reconnect", false, p)
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(if failed { "Try again" } else { "Reconnect" }).build(window, cx))
            .when(!live, |el| el.bg(p.hover))
            .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| this.connect_desktop(id, window, cx)))
            .into_any_element();
        vec![disconnect, reconnect]
    }
}

/// The Remote Desktop a Session shows, if it is one.
pub(super) fn desktop_protocol(entry: &SessionEntry) -> Option<Protocol> {
    match entry.kind() {
        SessionKind::Desktop { protocol, .. } => Some(*protocol),
        _ => None,
    }
}
