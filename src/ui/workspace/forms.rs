//! The host and project forms.
//!
//! Both edit the settings a Project hands down to its Hosts in the same way: the Project sets
//! a default (user, Credential, Jump Hosts, Startup Commands), and in the host form each one
//! is a choice between taking the Project's, setting the Host's own, or switching it off.
//! Jump Hosts, Port Forwards and Startup Commands add up instead: the Project's come first,
//! then the Host's, and the host form has a switch to leave the Project's out.

use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, App, ClickEvent, Context, Entity, FontWeight, Hsla, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;

use super::settings::{group, setting_row, settings_block, stacked};
use super::windows::{EnterWindow as _, UpdateEntered as _};
use super::{FIRST_PROJECT_COLOR, FIRST_PROJECT_NAME, Overlay, Workspace, field_label, form_field, icon_picker, kbd, segmented, switch};
use crate::model::{AgentUse, CredentialId, Desktop, ForwardKind, Host, Inherited, JumpHost, Library, PortForward, Project, Protocol, StartupCommand};
use crate::session::agent::{self, Agent};
use crate::theme::{AppPalette, project_color};
use crate::ui::widgets::{ButtonKind, IconButtonSize, badge, button, icon_button, icon_button_sized, icon_el, icon_text_button};
use crate::vault::{Credential, Secret};

mod dialog;
mod ftp_server;
mod host;
mod jump_hosts;
mod key_files;
mod port_forwards;
mod project;
mod remote_desktops;
mod startup_commands;

use jump_hosts::{JumpEntry, JumpRow};
use ftp_server::FtpRow;
use port_forwards::ForwardRow;
use remote_desktops::DesktopRow;
use startup_commands::CommandRow;

// The rest of the workspace reaches these through `forms::`.
pub(super) use dialog::{HOST_FORM_WIDTH, WIDE_FORM_WIDTH, footer_row, form_footer, form_header, single_dialog};

/// Where a Host takes a setting from, as picked in the host form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Source {
    Project,
    Own,
    Off,
}

impl Source {
    fn of<T>(setting: &Inherited<T>) -> Self {
        match setting {
            Inherited::Project => Source::Project,
            Inherited::Own(_) => Source::Own,
            Inherited::Off => Source::Off,
        }
    }
}

/// Which of the SSH Agent's keys a Host signs in with, as picked in the host form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AgentChoice {
    Any,
    One,
    Off,
}

/// The agent's keys as the host form lists them: `None` while the agent is asked.
type AgentKeys = Option<Result<Vec<agent::Key>, String>>;

/// Under Agent Forwarding when it is on: what it lets the server do.
const FORWARD_AGENT_WARNING: &str = "git and ssh on the host can sign in with your agent's keys while you're connected. \
    So can anyone with root there: forward only to hosts you trust.";

/// How a Host or Project signs in, as picked in a form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SignIn {
    /// Host: the Project Credential (or asked, if the Project has none).
    Project,
    /// Keep the Credential already saved (editing only).
    Saved,
    /// Import a private key file into the Vault.
    KeyFile,
    /// No saved Credential: asked on connect, then offered for saving.
    Ask,
}

/// A page of the host or project form, picked in the form's side rail.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FormTab {
    General,
    SignIn,
    JumpHosts,
    Forwards,
    Terminal,
    Sessions,
}

impl FormTab {
    const HOST: [FormTab; 6] = [Self::General, Self::SignIn, Self::JumpHosts, Self::Forwards, Self::Terminal, Self::Sessions];
    const PROJECT: [FormTab; 5] = [Self::General, Self::SignIn, Self::JumpHosts, Self::Forwards, Self::Terminal];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::SignIn => "Sign-in",
            Self::JumpHosts => "Jump hosts",
            Self::Forwards => "Port forwards",
            Self::Terminal => "Terminal",
            Self::Sessions => "Sessions",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "sliders-horizontal",
            Self::SignIn => "key-round",
            Self::JumpHosts => "waypoints",
            Self::Forwards => "arrow-right-left",
            Self::Terminal => "square-terminal",
            Self::Sessions => "layers",
        }
    }

    /// The line under the page's title, for a project's form or a host's, if it has one.
    fn about(self, project: bool) -> Option<&'static str> {
        match (self, project) {
            (Self::SignIn, true) => Some("Defaults for its hosts. Each host can set its own instead."),
            (Self::Forwards, false) => Some("Ports carried through its SSH connection while a session is connected."),
            (Self::Sessions, _) => Some("What the host opens. Each session switched on is a tab in the title bar."),
            _ => None,
        }
    }
}

/// A form's complaint, with the page to show it on (`None`: stay on the current one).
type FormError = (Option<FormTab>, String);

/// Attach a form's complaint to the page that has the field at fault.
fn on_tab(tab: FormTab) -> impl FnOnce(String) -> FormError {
    move |message| (Some(tab), message)
}

/// Add a Host to a Project, or edit one.
pub(super) struct HostForm {
    project_id: String,
    /// The Host being edited, by id; `None` adds one.
    editing: Option<String>,
    name: Entity<InputState>,
    address: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    key_path: Entity<InputState>,
    commands: Vec<CommandRow>,
    user_source: Source,
    sign_in: SignIn,
    agent: AgentChoice,
    /// The key for [`AgentChoice::One`], by fingerprint.
    agent_key: Option<String>,
    agent_keys: AgentKeys,
    /// Agent Forwarding: the Project's (Project), on (Own) or off.
    forward_agent: Source,
    /// Go through the Project's Jump Hosts first.
    use_project_jumps: bool,
    jumps: Vec<JumpRow>,
    /// Open the Project's Port Forwards too.
    use_project_forwards: bool,
    forwards: Vec<ForwardRow>,
    run_project_commands: bool,
    /// Highlight Rules color its output.
    highlight: bool,
    /// Programs on it may copy to the clipboard: always, never, or as Settings say (`None`).
    clipboard: Option<bool>,
    /// Whether it offers a terminal over SSH.
    terminal: bool,
    /// Whether it offers its files over SFTP.
    files: bool,
    /// Whether it offers a terminal over Telnet, and on which port (empty: 23).
    telnet: bool,
    telnet_port: Entity<InputState>,
    /// Its FTP server: switched on or off, with its settings.
    ftp: FtpRow,
    /// Its Remote Desktops: RDP, then VNC.
    desktops: [DesktopRow; 2],
    /// Opened from an unconfigured desktop's menu entry: show just that protocol's settings.
    desktop_setup: Option<Protocol>,
    /// Its default Session: what a click on the Host opens.
    opens: Protocol,
    /// The kinds of Session in the Sessions page's list, in tab order: those it offered when
    /// the form opened and those added since. Switching one off keeps it there; Remove takes
    /// it out.
    listed: Vec<Protocol>,
    /// The one picked in that list, its settings beside it.
    session: Protocol,
    icon: String,
    icon_query: Entity<InputState>,
    /// The page shown.
    tab: FormTab,
    error: Option<String>,
    unsaved: Unsaved,
}

/// Whether closing a host or project form throws anything away.
#[derive(Default)]
pub(super) struct Unsaved {
    /// What the form held when it opened (see [`UnsavedForm::values`]).
    opened_with: String,
    /// Closing it was asked for with changes made: "Discard your changes?" is on screen.
    pub(super) asking_discard: bool,
}

/// The host and project forms, which ask "Discard your changes?" before closing throws
/// something away.
pub(super) trait UnsavedForm {
    /// What the form's fields and choices hold (see [`field_values`]).
    fn values(&self, cx: &App) -> String;
    fn unsaved(&self) -> &Unsaved;
    fn unsaved_mut(&mut self) -> &mut Unsaved;
    fn name_field(&self) -> Entity<InputState>;

    /// Something was changed since the form opened.
    fn changed(&self, cx: &App) -> bool {
        self.values(cx) != self.unsaved().opened_with
    }

    /// Remember what the form holds as it opens, to compare against when it closes.
    fn opened(&mut self, cx: &App) {
        self.unsaved_mut().opened_with = self.values(cx);
    }
}

/// What a form's fields and choices hold, as one string: equal while nothing was changed.
/// Which page is shown, the icon search and errors aren't part of it.
fn field_values(fields: &[&Entity<InputState>], choices: String, cx: &App) -> String {
    let mut out = choices;
    for field in fields {
        out.push('\u{0}');
        out.push_str(&field.read(cx).value());
    }
    out
}

fn row_fields<'a>(commands: &'a [CommandRow], jumps: &'a [JumpRow], forwards: &'a [ForwardRow]) -> Vec<&'a Entity<InputState>> {
    let mut fields = vec![];
    for row in commands {
        fields.extend([&row.wait_for, &row.command]);
    }
    for row in jumps {
        fields.extend([&row.user, &row.address, &row.port, &row.password]);
    }
    for row in forwards {
        fields.extend([&row.port, &row.to_host, &row.to_port]);
    }
    fields
}

fn row_choices(commands: &[CommandRow], jumps: &[JumpRow], forwards: &[ForwardRow]) -> String {
    let jumps: Vec<_> = jumps.iter().map(|row| (&row.saved, row.remove_saved)).collect();
    let forwards: Vec<_> = forwards.iter().map(|row| (row.kind, row.open_to_network)).collect();
    format!("{}|{jumps:?}|{forwards:?}", commands.len())
}

impl UnsavedForm for HostForm {
    fn values(&self, cx: &App) -> String {
        let mut fields = vec![
            &self.name,
            &self.address,
            &self.port,
            &self.user,
            &self.key_path,
            &self.telnet_port,
            &self.ftp.port,
            &self.ftp.user,
            &self.ftp.password,
        ];
        fields.extend(row_fields(&self.commands, &self.jumps, &self.forwards));
        for desktop in &self.desktops {
            fields.extend([&desktop.port, &desktop.user, &desktop.domain, &desktop.password]);
        }
        let desktops: Vec<_> =
            self.desktops.iter().map(|d| (d.on, &d.saved, d.forget_saved, d.through_ssh)).collect();
        let ftp = (self.ftp.on, &self.ftp.saved, self.ftp.forget_saved, self.ftp.tls);
        let choices = format!(
            "{:?}|{:?}|{:?}|{:?}|{:?}|{}|{}|{}|{}|{:?}|{}|{}|{}|{ftp:?}|{desktops:?}|{:?}|{}|{}",
            self.user_source,
            self.sign_in,
            self.agent,
            self.agent_key,
            self.forward_agent,
            self.use_project_jumps,
            self.use_project_forwards,
            self.run_project_commands,
            self.highlight,
            self.clipboard,
            self.terminal,
            self.files,
            self.telnet,
            self.opens,
            self.icon,
            row_choices(&self.commands, &self.jumps, &self.forwards),
        );
        field_values(&fields, choices, cx)
    }

    fn unsaved(&self) -> &Unsaved {
        &self.unsaved
    }

    fn unsaved_mut(&mut self) -> &mut Unsaved {
        &mut self.unsaved
    }

    fn name_field(&self) -> Entity<InputState> {
        self.name.clone()
    }
}

impl UnsavedForm for ProjectForm {
    fn values(&self, cx: &App) -> String {
        let mut fields = vec![&self.name, &self.color_hex, &self.default_user, &self.key_path];
        fields.extend(row_fields(&self.commands, &self.jumps, &self.forwards));
        let choices = format!(
            "{}|{}|{:?}|{}|{}|{}",
            self.color,
            self.icon,
            self.sign_in,
            self.forward_agent,
            self.highlight,
            row_choices(&self.commands, &self.jumps, &self.forwards),
        );
        field_values(&fields, choices, cx)
    }

    fn unsaved(&self) -> &Unsaved {
        &self.unsaved
    }

    fn unsaved_mut(&mut self) -> &mut Unsaved {
        &mut self.unsaved
    }

    fn name_field(&self) -> Entity<InputState> {
        self.name.clone()
    }
}

/// Create a Project, or edit one.
pub(super) struct ProjectForm {
    editing: Option<String>,
    name: Entity<InputState>,
    /// A preset's name or `#RRGGBB`.
    color: String,
    /// The color as hex, beside the presets: shows the one picked, or takes a color of your own.
    color_hex: Entity<InputState>,
    icon: String,
    icon_query: Entity<InputState>,
    default_user: Entity<InputState>,
    sign_in: SignIn,
    key_path: Entity<InputState>,
    /// Agent Forwarding for its hosts.
    forward_agent: bool,
    jumps: Vec<JumpRow>,
    forwards: Vec<ForwardRow>,
    commands: Vec<CommandRow>,
    /// Highlight Rules color the output of its hosts and shells.
    highlight: bool,
    /// The page shown.
    tab: FormTab,
    error: Option<String>,
    unsaved: Unsaved,
}

/// The fields a host form and a project form both have, borrowed from the open one.
struct SharedForm<'a> {
    tab: &'a mut FormTab,
    error: &'a mut Option<String>,
    sign_in: &'a mut SignIn,
    key_path: &'a Entity<InputState>,
    jumps: &'a mut Vec<JumpRow>,
    forwards: &'a mut Vec<ForwardRow>,
    commands: &'a mut Vec<CommandRow>,
}

impl Workspace {

    /// A one-line form field; Enter in it submits the open form.
    fn form_input(&mut self, placeholder: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let (placeholder, value) = (placeholder.to_string(), value.to_string());
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value));
        self.watch_form_input(&field, window, cx);
        field
    }

    /// A form's field for a new password, saved to the Vault with the form.
    fn password_field(&mut self, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let field = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder));
        self.watch_form_input(&field, window, cx);
        field
    }

    fn watch_form_input(&mut self, field: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let sub = cx.subscribe_entered(field, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.submit_form(window, cx),
            // Typing answers the complaint: it goes until the next Save says otherwise.
            // The form shows what is typed elsewhere too (the jump host route, the rail's counts).
            InputEvent::Change => {
                let Some(form) = this.shared_form() else { return };
                form.error.take();
                cx.notify();
            }
            _ => {}
        });
        self._subscriptions.push(sub);
    }

    pub(super) fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.w.overlay, Some(Overlay::SerialForm(_))) {
            self.submit_serial_form(window, cx);
            return;
        }
        // A key file or a Jump Host's password goes into the Vault: ask for the master
        // password first, then save.
        let (sign_in, key_path, jumps, desktops, ftp) = match &self.w.overlay {
            Some(Overlay::HostForm(form)) => (form.sign_in, form.key_path.clone(), &form.jumps, &form.desktops[..], Some(&form.ftp)),
            Some(Overlay::ProjectForm(form)) => (form.sign_in, form.key_path.clone(), &form.jumps, &[][..], None),
            _ => return,
        };
        let new_password = jumps.iter().any(|row| !row.password.read(cx).value().is_empty());
        let desktop_password = desktops.iter().any(|row| row.on && !row.password.read(cx).value().is_empty());
        let ftp_password = ftp.is_some_and(|row| row.on && !row.password.read(cx).value().is_empty());
        if self.vault.is_none() {
            let reason = if sign_in == SignIn::KeyFile && !key_path.read(cx).value().trim().is_empty() {
                Some("The key file is copied into your vault, encrypted.")
            } else if new_password {
                Some("Jump host passwords are saved in your vault, encrypted.")
            } else if desktop_password {
                Some("Remote desktop passwords are saved in your vault, encrypted.")
            } else if ftp_password {
                Some("FTP passwords are saved in your vault, encrypted.")
            } else {
                None
            };
            if let Some(reason) = reason {
                // Save pressed again while the popover asks: saved once, not twice.
                if !self.pending_here().any(|job| matches!(job, super::Pending::Form)) {
                    self.pending.push((self.w.id, super::Pending::Form));
                }
                self.show_unlock(reason, window, cx);
                return;
            }
        }
        match &self.w.overlay {
            Some(Overlay::HostForm(_)) => self.submit_host_form(window, cx),
            Some(Overlay::ProjectForm(_)) => self.submit_project_form(window, cx),
            _ => {}
        }
    }

    fn host_form(&mut self) -> Option<&mut HostForm> {
        match self.w.overlay.as_mut() {
            Some(Overlay::HostForm(form)) => Some(form),
            _ => None,
        }
    }

    fn project_form(&mut self) -> Option<&mut ProjectForm> {
        match self.w.overlay.as_mut() {
            Some(Overlay::ProjectForm(form)) => Some(form),
            _ => None,
        }
    }

    /// What the open host or project form has in common with the other.
    fn shared_form(&mut self) -> Option<SharedForm<'_>> {
        match self.w.overlay.as_mut()? {
            Overlay::HostForm(f) => Some(SharedForm {
                tab: &mut f.tab,
                error: &mut f.error,
                sign_in: &mut f.sign_in,
                key_path: &f.key_path,
                jumps: &mut f.jumps,
                forwards: &mut f.forwards,
                commands: &mut f.commands,
            }),
            Overlay::ProjectForm(f) => Some(SharedForm {
                tab: &mut f.tab,
                error: &mut f.error,
                sign_in: &mut f.sign_in,
                key_path: &f.key_path,
                jumps: &mut f.jumps,
                forwards: &mut f.forwards,
                commands: &mut f.commands,
            }),
            _ => None,
        }
    }

    /// Save a changed copy of the Library. It is taken only once it is on disk, so a failed
    /// write changes nothing.
    pub(super) fn commit_library(&mut self, library: Library) -> Result<(), String> {
        self.save_library(&library).map_err(|err| format!("Couldn't save: {err:#}"))?;
        self.library = library;
        Ok(())
    }

    /// Credentials added for a form that then could not be saved: take them out of the Vault
    /// again, or every retry would leave another copy nothing uses.
    fn forget_added(&mut self, ids: Vec<CredentialId>) {
        if let Some(vault) = self.vault.as_mut() {
            for id in ids {
                let _ = vault.remove(&id);
            }
        }
    }

    /// Put a password typed into a form in the Vault as a new Credential, and note it in
    /// `added`. On failure (`locked` says why when the Vault is locked), all of `added` leaves
    /// the Vault again: the form is not saved.
    fn add_password(&mut self, label: String, password: String, locked: &str, added: &mut Vec<CredentialId>) -> Result<CredentialId, String> {
        let result = match self.vault.as_mut() {
            Some(vault) => {
                vault.add(Credential { label, secret: Secret::Password { password } }).map_err(|err| format!("Couldn't store the password: {err}"))
            }
            None => Err(locked.to_string()),
        };
        match result {
            Ok(id) => {
                added.push(id.clone());
                Ok(id)
            }
            Err(err) => {
                self.forget_added(std::mem::take(added));
                Err(err)
            }
        }
    }

    /// Save a form: put the Jump Hosts' new passwords in the Vault, change a copy of the
    /// Library with them, and commit it. On failure the new passwords leave the Vault again;
    /// on success, passwords no Jump Host uses any more do.
    fn commit_form(
        &mut self,
        jumps: Vec<JumpEntry>,
        mut added: Vec<CredentialId>,
        before: Vec<JumpHost>,
        change: impl FnOnce(&mut Library, Vec<JumpHost>),
    ) -> Result<(), String> {
        let mut saved = Vec::with_capacity(jumps.len());
        for JumpEntry { mut jump, new_password } in jumps {
            if let Some(password) = new_password {
                let label = format!("{} (jump host)", jump.label());
                jump.credential = Some(self.add_password(label, password, "Unlock the vault to save the jump host's password.", &mut added)?);
            }
            saved.push(jump);
        }
        let mut library = self.library.clone();
        change(&mut library, saved);
        match self.commit_library(library) {
            Ok(()) => {
                self.forget_unused_credentials(before.into_iter().filter_map(|j| j.credential));
                Ok(())
            }
            Err(err) => {
                self.forget_added(added);
                Err(err)
            }
        }
    }

    /// Turn to the page with the field a complaint is about, so it is in view beside it.
    fn show_failed_tab(&mut self, result: Result<(), FormError>) -> Result<(), String> {
        result.map_err(|(tab, message)| {
            if let (Some(tab), Some(form)) = (tab, self.shared_form()) {
                *form.tab = tab;
            }
            message
        })
    }

    /// Show `message` on the open host or project form.
    pub(super) fn show_form_error(&mut self, message: &str, cx: &mut Context<Self>) {
        if let Some(form) = self.shared_form() {
            *form.error = Some(message.to_string());
        }
        cx.notify();
    }

    fn finish_form(&mut self, result: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.close_overlay(window, cx),
            Err(message) => self.show_form_error(&message, cx),
        }
    }
}

/// The hint of a password field in a form where a policy keeps passwords out of the Vault.
const PASSWORD_ASKED: &str = "Asked when connecting. Your organization doesn't allow saving passwords.";

/// The field for a password a form saves in the Vault: disabled where a policy rules that out.
fn saved_password_input(input: &Entity<InputState>, p: AppPalette) -> AnyElement {
    if crate::policy::current().disable_saved_passwords {
        return Input::new(input).disabled(true).into_any_element();
    }
    crate::ui::widgets::password_input(input, p).into_any_element()
}

/// A choice picked with a segmented control, written back into the host form with `set`.
/// Picking one answers the form's complaint, as typing does.
fn host_choice<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(&'static str, T)],
    current: T,
    p: AppPalette,
    cx: &mut Context<Workspace>,
    set: impl Fn(&mut HostForm, T) + Clone + 'static,
) -> AnyElement {
    let labels: Vec<(&'static str, bool)> = options.iter().map(|(l, s)| (*l, *s == current)).collect();
    let picks: Vec<T> = options.iter().map(|(_, s)| *s).collect();
    segmented(id, &labels, p, cx, move |this, i, _, cx| {
        if let Some(form) = this.host_form() {
            set(form, picks[i]);
            form.error = None;
        }
        cx.notify();
    })
}

/// Under "Highlight output", while the Project lets its Hosts highlight.
const HIGHLIGHT_HINT: &str = "Marks what your highlight rules match. The rules are in Settings → Highlight rules.";

/// A count in the form's rail; nothing for none.
fn count_note(n: usize) -> Option<String> {
    (n > 0).then(|| n.to_string())
}

/// The "Highlight output" row of a host or project form.
fn highlight_row(
    id: &'static str,
    on: bool,
    hint: &'static str,
    p: AppPalette,
    cx: &mut Context<Workspace>,
    flip: impl Fn(&mut Workspace) + 'static,
) -> AnyElement {
    let toggle = switch(id.into(), "Highlight output", on, p).on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
        flip(this);
        cx.notify();
    }));
    setting_row(p, "Highlight output", hint, toggle.into_any_element())
}

/// Which of a Project's Hosts take one of its settings and which set their own, as a line
/// under the setting. Nothing for a Project without Hosts (a new one).
fn reach_note(hosts: &[&Host], uses: impl Fn(&Host) -> bool, p: AppPalette) -> Option<AnyElement> {
    let total = hosts.len();
    let own: Vec<&str> = hosts.iter().filter(|h| !uses(h)).map(|h| h.name.as_str()).collect();
    let text = match (total, own.len()) {
        (0, _) => return None,
        (1, 0) => "Its host uses this.".to_string(),
        (1, _) => format!("{} sets its own instead.", own[0]),
        (_, 0) => format!("All {total} of its hosts use this."),
        (_, n) if n == total => format!("None of its {total} hosts use this: each sets its own."),
        (_, n) => format!("{} of {total} hosts use this. Set their own: {}.", total - n, name_list(&own)),
    };
    Some(
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .child(div().pt(px(2.)).flex_shrink_0().child(icon_el("users", 13., p.text_faint)))
            .child(div().flex_1().min_w_0().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(text))
            .into_any_element(),
    )
}

/// Up to three names, then how many more.
fn name_list(names: &[&str]) -> String {
    match names.len() {
        0..=3 => names.join(", "),
        n => format!("{} and {} more", names[..3].join(", "), n - 3),
    }
}

fn hint_text(text: String, p: AppPalette) -> AnyElement {
    div().text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(text).into_any_element()
}

/// `shown`, in the room of the tallest of `others` too: text that switches between them doesn't
/// move what is below it. The others are laid out unseen in the same place.
pub(super) fn in_room_of(others: impl IntoIterator<Item = AnyElement>, shown: impl IntoElement) -> gpui::Div {
    let place = || div().col_start(1).row_start(1).min_w_0();
    div()
        .grid()
        .grid_cols(1)
        .children(others.into_iter().map(|other| place().invisible().child(other)))
        .child(place().child(shown))
}

/// [`stacked`], for a hint that goes with the choice made below it: it keeps the room of the
/// longest of `hints`, so the choices stay under the pointer as they are clicked.
fn stacked_steady(label: &str, hint: &str, hints: &[&str], p: AppPalette) -> gpui::Div {
    let hints = hints.iter().map(|hint| hint_text(hint.to_string(), p));
    div().flex().flex_col().gap(px(12.)).child(
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(div().text_size(px(13.5)).font_weight(crate::theme::MEDIUM).text_color(p.text).child(label.to_string()))
            .child(in_room_of(hints, hint_text(hint.to_string(), p))),
    )
}

/// [`setting_row`] for a switch whose hint says what it does as it is set, `(on, off)`: it keeps
/// the room of the longer one.
fn switch_row_steady(label: &str, on: bool, hints: (&str, &str), control: AnyElement, p: AppPalette) -> AnyElement {
    let hint = if on { hints.0 } else { hints.1 };
    div()
        .flex()
        .items_center()
        .gap(px(24.))
        .child(stacked_steady(label, hint, &[hints.0, hints.1], p).flex_1().min_w_0())
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// A port field: empty is 22.
fn parse_port(text: &str) -> Option<u16> {
    match text {
        "" => Some(22),
        port => port.parse::<u16>().ok().filter(|p| *p > 0),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::keyboard_tests::Probe;
    use super::*;

    fn error(probe: &Probe, cx: &mut App) -> Option<String> {
        probe.with(cx, |this, _, _| this.shared_form().unwrap().error.clone())
    }

    /// "…unlock it, or leave them out": emptying the password leaves it out.
    #[test]
    fn typing_in_a_password_field_answers_the_forms_complaint() {
        Probe::run(|probe, cx| {
            for which in 0..4 {
                let field = probe.with(cx, |this, window, cx| {
                    this.open_edit_host("lab".into(), "web01".into(), window, cx);
                    let jump = this.jump_row(None, window, cx);
                    let form = this.host_form().unwrap();
                    let field = match which {
                        0 => jump.password.clone(),
                        1 => form.ftp.password.clone(),
                        n => form.desktops[n - 2].password.clone(),
                    };
                    form.jumps.push(jump);
                    this.pending.push((this.w.id, super::super::Pending::Form));
                    this.skip_unlock(window, cx);
                    field
                });
                assert!(error(probe, cx).is_some());
                probe.with(cx, |_, _, cx| field.update(cx, |_, cx| cx.emit(InputEvent::Change)));
                assert_eq!(error(probe, cx), None, "field {which}");
                probe.with(cx, |this, window, cx| this.close_overlay(window, cx));
            }
        });
    }

    #[test]
    fn removing_the_row_at_fault_answers_the_forms_complaint() {
        Probe::run(|probe, cx| {
            probe.with(cx, |this, window, cx| {
                this.open_edit_host("lab".into(), "web01".into(), window, cx);
                let jump = this.jump_row(Some(&JumpHost::new("")), window, cx);
                jump.user.update(cx, |field, cx| field.set_value("ops", window, cx));
                this.host_form().unwrap().jumps.push(jump);
                this.submit_form(window, cx);
                let form = this.host_form().unwrap();
                assert_eq!(form.error.as_deref(), Some("Type the host name or IP of jump host 1, or remove it."));
                let key = form.jumps[0].key;
                this.remove_jump_row(key);
                assert_eq!(this.host_form().unwrap().error, None);

                let waits = StartupCommand { wait_for: Some("$".into()), command: String::new() };
                let command = this.command_row(Some(&waits), window, cx);
                this.host_form().unwrap().commands.push(command);
                this.submit_form(window, cx);
                let form = this.host_form().unwrap();
                assert_eq!(form.error.as_deref(), Some("Type the command to run in startup command 1, or remove it."));
                let key = form.commands[0].key;
                this.remove_command_row(key);
                assert_eq!(this.host_form().unwrap().error, None);

                for _ in 0..2 {
                    let forward = this.forward_row(Some(&PortForward::socks(1080)), window, cx);
                    this.host_form().unwrap().forwards.push(forward);
                }
                this.submit_form(window, cx);
                let form = this.host_form().unwrap();
                assert!(form.error.as_deref().is_some_and(|error| error.starts_with("Port forwards 1 and 2 both listen")));
                let key = form.forwards[1].key;
                this.remove_forward_row(key);
                assert_eq!(this.host_form().unwrap().error, None);
            });
        });
    }

    #[test]
    fn a_hint_keeps_the_room_of_the_longest_one() {
        use std::{cell::RefCell, rc::Rc};
        const LONG: &str = "A hint that is long enough to need several lines in a column as narrow as the one it is drawn in here.";

        /// Heights of a short hint in the long one's room, the long one there, and each alone.
        struct Hints(Rc<RefCell<Vec<f32>>>);
        impl gpui::Render for Hints {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let p = AppPalette::dark();
                let heights = self.0.clone();
                div()
                    .w(px(200.))
                    .flex()
                    .flex_col()
                    .child(stacked_steady("Label", "Short.", &["Short.", LONG], p))
                    .child(stacked_steady("Label", LONG, &["Short.", LONG], p))
                    .child(stacked_steady("Label", "Short.", &[], p))
                    .child(stacked_steady("Label", LONG, &[], p))
                    .child(switch_row_steady("Label", true, ("Short.", LONG), div().into_any_element(), p))
                    .child(switch_row_steady("Label", false, ("Short.", LONG), div().into_any_element(), p))
                    .on_children_prepainted(move |children, _, _| {
                        *heights.borrow_mut() = children.iter().map(|bounds| f32::from(bounds.size.height)).collect();
                    })
            }
        }

        let heights = Rc::new(RefCell::new(vec![]));
        let seen = heights.clone();
        Probe::run(move |_, cx| {
            let window = cx.open_window(gpui::WindowOptions::default(), |_, cx| cx.new(|_| Hints(seen))).unwrap();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        });
        let heights = heights.borrow();
        let [short, long, short_alone, long_alone, on, off] = heights[..] else { panic!("{heights:?}") };
        assert!(short_alone + 17. <= long_alone, "{heights:?}");
        assert_eq!((short, long), (long_alone, long_alone), "{heights:?}");
        assert_eq!(on, off, "{heights:?}");
    }

    /// A kind of Session picked in the + menu is switched on for the user, who changed nothing yet.
    #[test]
    fn a_setup_closed_untouched_doesnt_ask_to_discard() {
        Probe::run(|probe, cx| {
            for protocol in [Protocol::Rdp, Protocol::Telnet, Protocol::Ftp] {
                probe.with(cx, |this, window, cx| this.set_up_session("lab".into(), "web01".into(), protocol, window, cx));
                assert!(probe.with(cx, |this, _, _| this.w.overlay.is_some()));
                probe.press("escape", cx);
                assert!(probe.with(cx, |this, _, _| this.w.overlay.is_none()), "{protocol:?}");
            }
            // A change still asks.
            probe.with(cx, |this, window, cx| {
                this.set_up_session("lab".into(), "web01".into(), Protocol::Telnet, window, cx);
                let port = this.host_form().unwrap().telnet_port.clone();
                port.update(cx, |field, cx| field.set_value("2323", window, cx));
            });
            probe.press("escape", cx);
            assert!(probe.with(cx, |this, _, _| this.asking_discard().is_some_and(|asking| *asking)));
        });
    }
}
