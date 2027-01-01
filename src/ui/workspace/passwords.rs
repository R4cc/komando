//! Saving what a Session asks to remember (user names, passwords), and its output's
//! exports.

use super::*;

impl Workspace {
    // ---- passwords & output -----------------------------------------------------------

    /// Save a user name typed for one hop of a Session: as the Host's own, or for the Jump
    /// Host where it is saved.
    pub(super) fn save_user(&mut self, session_id: usize, hop: usize, at: &session::SignedInAt, user: String, cx: &mut Context<Self>) {
        if !self.still_leads_to(session_id, hop, at, "user name", cx) {
            return;
        }
        if let Some(host_id) = self.ftp_host_of(session_id) {
            return self.save_ftp_user(&host_id, user, cx);
        }
        let mut library = self.library.clone();
        let saved = match self.hop_target(session_id, hop) {
            Some(HopTarget::Jump(jump)) => library.jump_host_mut(&jump.owner).map(|j| j.user = Some(user)),
            Some(HopTarget::Host { host_id, .. }) => {
                library.hosts.iter_mut().find(|h| h.id == host_id).map(|h| h.user = model::Inherited::Own(user))
            }
            None => None,
        };
        if saved.is_none() {
            return;
        }
        match self.commit_library(library) {
            Ok(()) => self.show_toast("User name saved.", cx),
            Err(err) => self.show_toast(err, cx),
        }
    }

    /// Save a password typed for a Jump Host on a Session's way, where that Jump Host is
    /// saved. It gets a Credential of its own; the one it had goes once nothing uses it.
    fn save_jump_password(&mut self, jump: model::RouteJump, mut password: zeroize::Zeroizing<String>, cx: &mut Context<Self>) {
        let Some(vault) = self.vault.as_mut() else { return };
        let label = format!("{} (jump host)", jump.jump.label());
        // Moved, not copied: the Credential wipes it when dropped.
        let password = std::mem::take(&mut *password);
        let cred_id = match vault.add(Credential { label, secret: Secret::Password { password } }) {
            Ok(id) => id,
            Err(err) => return self.show_toast(format!("Couldn't save: {err}"), cx),
        };
        let mut library = self.library.clone();
        let Some(saved) = library.jump_host_mut(&jump.owner) else {
            let _ = vault.remove(&cred_id);
            return;
        };
        let before = saved.credential.replace(cred_id.clone());
        match self.save_library(&library) {
            Ok(_) => {
                self.library = library;
                self.forget_unused_credentials(before);
                self.show_toast("Password saved to the vault.", cx);
            }
            Err(err) => {
                if let Some(vault) = self.vault.as_mut() {
                    let _ = vault.remove(&cred_id);
                }
                self.show_toast(format!("Couldn't save the password: {err:#}"), cx);
            }
        }
    }

    /// Take Credentials out of the Vault that nothing in the Library uses any more.
    pub(super) fn forget_unused_credentials(&mut self, ids: impl IntoIterator<Item = model::CredentialId>) {
        let Some(vault) = self.vault.as_mut() else { return };
        for id in ids {
            if self.library.credential_users(&id) == 0 {
                let _ = vault.remove(&id);
            }
        }
    }

    /// Save a password typed for one hop of a Session for that hop's Host.
    pub(super) fn save_password(
        &mut self,
        session_id: usize,
        hop: usize,
        at: &session::SignedInAt,
        mut password: zeroize::Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.still_leads_to(session_id, hop, at, "password", cx) {
            return;
        }
        if let Some(host_id) = self.ftp_host_of(session_id) {
            return self.save_ftp_password(&host_id, password, cx);
        }
        let (project_id, host_id) = match self.hop_target(session_id, hop) {
            Some(HopTarget::Host { project_id, host_id }) => (project_id, host_id),
            Some(HopTarget::Jump(jump)) => return self.save_jump_password(jump, password, cx),
            None => return,
        };
        let Some(resolved) = self.library.resolve(&project_id, &host_id) else { return };
        let Some(vault) = self.vault.as_mut() else { return };
        let label = format!("{}@{}", resolved.user.clone().unwrap_or_default(), resolved.name);
        // Moved, not copied: the Credential wipes it when dropped.
        let credential = Credential { label, secret: Secret::Password { password: std::mem::take(&mut *password) } };

        // Replace the secret in place when the Host already has its own password Credential, so
        // every Host sharing it picks up the new password — never overwrite a saved private key.
        // One deleted from the Vault (with the Library not updated) gets a new one.
        let credential = match (&resolved.credential_source, resolved.credential.as_deref()) {
            (CredentialSource::Host, Some(id)) => match vault.replace_password(id, credential) {
                Ok(crate::vault::ReplacePassword::Replaced) => {
                    self.show_toast("Password saved to the vault.", cx);
                    return;
                }
                Ok(crate::vault::ReplacePassword::HasKey) => {
                    self.show_toast(
                        "The password wasn't saved: this host uses a saved key. Change sign-in in Edit host… to switch to a password.",
                        cx,
                    );
                    return;
                }
                Ok(crate::vault::ReplacePassword::Missing(credential)) => credential,
                Err(err) => return self.show_toast(format!("Couldn't save: {err}"), cx),
            },
            _ => credential,
        };
        let cred_id = match vault.add(credential) {
            Ok(id) => id,
            Err(err) => return self.show_toast(format!("Couldn't save: {err}"), cx),
        };
        let Some(index) = self.library.hosts.iter().position(|h| h.id == host_id) else { return };
        let before = std::mem::replace(&mut self.library.hosts[index].credential, model::Inherited::Own(cred_id.clone()));
        match self.save_library(&self.library) {
            Ok(_) => self.show_toast("Password saved to the vault.", cx),
            Err(err) => {
                // The Host would lose its new Credential at the next start: undo both, so
                // what is shown is what is saved.
                self.library.hosts[index].credential = before;
                if let Some(vault) = self.vault.as_mut() {
                    let _ = vault.remove(&cred_id);
                }
                self.show_toast(format!("Couldn't save the password: {err:#}"), cx);
            }
        }
    }

    /// The Host of FTP Session `session_id`, whose sign-in is its FTP server's own.
    /// Whether hop `hop` of a Session still leads to where it signed in. A Jump Host removed or
    /// moved, or an address changed, while sign-in or the Vault waited would otherwise put what
    /// was typed for one server on another, which would be sent it next time.
    fn still_leads_to(&mut self, session_id: usize, hop: usize, at: &session::SignedInAt, what: &str, cx: &mut Context<Self>) -> bool {
        if self.hop_endpoint(session_id, hop).as_ref() == Some(at) {
            return true;
        }
        self.show_toast(format!("The {what} wasn't saved: the server it was typed for changed in the meantime."), cx);
        false
    }

    pub(super) fn ftp_host_of(&self, session_id: usize) -> Option<String> {
        match self.sessions.get(session_id)?.kind() {
            SessionKind::Ftp { host_id } => Some(host_id.clone()),
            _ => None,
        }
    }

    /// Save a user name typed for a Host's FTP server.
    fn save_ftp_user(&mut self, host_id: &str, user: String, cx: &mut Context<Self>) {
        let mut library = self.library.clone();
        let Some(host) = library.hosts.iter_mut().find(|h| h.id == host_id) else { return };
        host.ftp_server.user = Some(user);
        match self.commit_library(library) {
            Ok(()) => self.show_toast("User name saved.", cx),
            Err(err) => self.show_toast(err, cx),
        }
    }

    /// Save a password typed for a Host's FTP server in the Vault, in place of the one it had.
    fn save_ftp_password(&mut self, host_id: &str, mut password: zeroize::Zeroizing<String>, cx: &mut Context<Self>) {
        let Some(index) = self.library.hosts.iter().position(|h| h.id == host_id) else { return };
        let Some(vault) = self.vault.as_mut() else { return };
        let host = &self.library.hosts[index];
        let label = match &host.ftp_server.user {
            Some(user) => format!("{user}@{} (FTP)", host.name),
            None => format!("{} (FTP)", host.name),
        };
        // Moved, not copied: the Credential wipes it when dropped.
        let credential = Credential { label, secret: Secret::Password { password: std::mem::take(&mut *password) } };
        // One deleted from the Vault (with the Library not updated) gets a new one.
        let existing = host.ftp_server.credential.clone().filter(|id| vault.get(id).is_some());
        let result = match &existing {
            Some(id) => vault.replace(id, credential).map(|_| id.clone()),
            None => vault.add(credential),
        };
        let cred_id = match result {
            Ok(id) => id,
            Err(err) => return self.show_toast(format!("Couldn't save the password: {err:#}"), cx),
        };
        if existing.is_some() {
            return self.show_toast("Password saved to the vault.", cx);
        }
        self.library.hosts[index].ftp_server.credential = Some(cred_id.clone());
        match self.save_library(&self.library) {
            Ok(_) => self.show_toast("Password saved to the vault.", cx),
            Err(err) => {
                self.library.hosts[index].ftp_server.credential = None;
                if let Some(vault) = self.vault.as_mut() {
                    let _ = vault.remove(&cred_id);
                }
                self.show_toast(format!("Couldn't save the password: {err:#}"), cx);
            }
        }
    }

    pub(super) fn copy_output_text(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.active_entry().and_then(|e| e.ui.view.terminal()) else { return };
        let text = view.read(cx).output_text();
        let lines = text.lines().count();
        self.copy_as_text(text, lines, "line", cx);
    }

    pub(super) fn copy_output_file(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry() else { return };
        let Some(view) = entry.ui.view.terminal() else { return };
        let text = view.read(cx).output_text();
        let stem = entry.label().to_string();
        self.copy_as_file(&stem, &text, cx);
    }

    /// Copy `text` to the clipboard, and say how many `what` (lines, commands) it holds.
    pub(super) fn copy_as_text(&mut self, text: String, count: usize, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.show_toast(format!("Copied {} as text.", crate::ui::widgets::plural(count, what)), cx);
    }

    /// Save `text` as a .txt file named after `stem` and the time, and copy the file to the
    /// clipboard.
    pub(super) fn copy_as_file(&mut self, stem: &str, text: &str, cx: &mut Context<Self>) {
        let name = format!("{}_{}.txt", sanitize(stem), chrono::Local::now().format("%Y-%m-%d_%H-%M-%S"));
        match crate::export::write_and_copy_file(&name, text, cx) {
            Ok(note) => self.show_toast(format!("Copied {name}{note}"), cx),
            Err(err) => self.show_toast(format!("Couldn't create file: {err:#}"), cx),
        }
    }

    /// A short note in the corner. It stays long enough to read: four seconds, longer for a
    /// long message such as an error with its cause.
    pub(super) fn show_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let message = message.into();
        let millis = (2500 + 60 * message.chars().count() as u64).clamp(4000, 10_000);
        self.show_toast_for(message, Duration::from_millis(millis), cx);
    }

    /// Save `library` as the user's Hosts and Projects, unless their file couldn't be read or
    /// kept aside at start: saving would replace their only copy.
    pub(super) fn save_library(&self, library: &Library) -> anyhow::Result<()> {
        if let Some(held) = &self.library_read_only {
            anyhow::bail!("{} {}, so Komando won't save over it. {}", held.path.display(), held.why(), held.remedy());
        }
        let path = self.data_dir.join(Library::FILE);
        // Checked and written under one lock, so another window's save can't come between.
        crate::model::with_file_lock(&path, || {
            if crate::model::file_revision(&path) != self.library_revision.get() {
                anyhow::bail!(
                    "{} was changed by another Komando window since this one read it, so this window won't save over it. \
                     Make the change in that window, or close this one and open Komando again.",
                    path.display()
                );
            }
            match library.save_revision(&self.data_dir) {
                Ok(revision) => {
                    self.library_revision.set(Some(revision));
                    crate::backup::after_save(&self.data_dir);
                    Ok(())
                }
                Err(err) => {
                    // Possibly written all the same (the rename can succeed and report failure).
                    self.library_revision.set(crate::model::file_revision(&path));
                    Err(err)
                }
            }
        })
    }

    pub(super) fn show_toast_for(&mut self, message: impl Into<SharedString>, duration: Duration, cx: &mut Context<Self>) {
        let shown = Instant::now();
        self.w.toast = Some((message.into(), shown));
        let here = self.w.id;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                // Unless a newer toast replaced it.
                let Some(state) = this.state_of(here) else { return };
                if state.toast.as_ref().is_some_and(|(_, at)| *at == shown) {
                    state.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keep the sidebar and its saved expansion state in one place.
    pub(super) fn set_project_collapsed(&mut self, project: &str, collapsed: bool, cx: &mut Context<Self>) {
        let changed = if collapsed {
            self.settings.collapsed_projects.insert(project.to_owned())
        } else {
            self.settings.collapsed_projects.remove(project)
        };
        if changed {
            self.save_settings(cx);
            cx.notify();
        }
    }

    /// Save the settings, and say so when that fails instead of dropping the change silently.
    pub(super) fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(held) = &self.settings_read_only {
            let message = format!("Settings aren't saved: {} {}. {}.", held.path.display(), held.why(), held.remedy());
            self.show_toast(message, cx);
        } else if let Err(err) = self.settings.save_changes(&self.data_dir, &mut self.settings_seen) {
            self.show_toast(format!("Couldn't save settings: {err:#}"), cx);
        }
    }
}
