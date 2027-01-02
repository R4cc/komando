//! Where the keyboard is, tried in a real (headless) window: what is typed reaches what is on
//! screen, and never a Session behind a dialog.

use super::*;
use gpui::{AnyWindowHandle, KeyUpEvent, Keystroke, WindowOptions};

/// A window with a project "Lab" that has the host web01, and its Workspace.
pub(super) struct Probe {
    pub(super) window: AnyWindowHandle,
    ws: Entity<Workspace>,
}

impl Probe {
    pub(super) fn run(test: impl FnOnce(&Probe, &mut App) + 'static) {
        let dir = std::env::temp_dir().join(format!("komando-keyboard-{}", uuid::Uuid::new_v4()));
        Settings { onboarded: true, check_for_updates: false, usage_ping: false, ..Settings::default() }.save(&dir).unwrap();
        let mut project = Project::new("Lab", "blue", "folder");
        project.id = "lab".into();
        // Its desktop waits for the SSH session, so opening it connects nowhere.
        let vnc = model::Desktop { through_ssh: true, ..model::Desktop::new(Protocol::Vnc) };
        let mut host = Host::new("web01", "127.0.0.1");
        (host.id, host.vnc, host.vnc_enabled) = ("web01".into(), Some(vnc), true);
        project.hosts = vec![host.id.clone()];
        Library { shells: Some(vec![]), projects: vec![project], hosts: vec![host] }.save(&dir).unwrap();
        let data_dir = dir.clone();
        gpui_platform::headless().run(move |cx| {
            crate::init(cx);
            let mut made = None;
            let window = cx
                .open_window(WindowOptions::default(), |window, cx| {
                    let ws = cx.new(|cx| Workspace::new(data_dir, Startup::default(), window, cx));
                    made = Some(ws.clone());
                    cx.new(|cx| gpui_component::Root::new(ws, window, cx))
                })
                .unwrap();
            let probe = Probe { window: window.into(), ws: made.unwrap() };
            probe.draw(cx);
            test(&probe, cx);
            // Quit after the headless event loop starts; an earlier quit is reset on entry.
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(10)).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Draw the window. The sidebar may be the last frame's again: it must still say what the
    /// Workspace does.
    pub(super) fn draw(&self, cx: &mut App) {
        let full_screen = cx
            .update_window(self.window, |_, window, cx| {
                window.draw(cx).clear(cx);
                window.is_fullscreen()
            })
            .unwrap();
        let ws = self.ws.read(cx);
        if !full_screen
            && ws.w.page == Page::Sessions
            && ws.w.sidebar_visible
            && let Some(drawn) = &ws.w.sidebar_drawn
        {
            assert_eq!(*drawn, ws.sidebar_state(cx), "the sidebar shows something that changed without a notify");
        }
    }

    /// Whether the next frame, one only `view` asks for, builds the sidebar again.
    pub(super) fn builds_sidebar_for(&self, view: &Entity<TerminalView>, cx: &mut App) -> bool {
        let before = self.ws.update(cx, |this, _| this.w.sidebar_drawn.take());
        view.update(cx, |_, cx| cx.notify());
        self.draw(cx);
        self.ws.update(cx, |this, cx| {
            let built = this.w.sidebar_drawn.is_some();
            if !built {
                this.w.sidebar_drawn = before;
                assert!(this.w.sidebar_drawn.as_ref().is_none_or(|drawn| *drawn == this.sidebar_state(cx)));
            }
            built
        })
    }

    /// Work on the Workspace, then draw what came of it.
    pub(super) fn with<R>(&self, cx: &mut App, f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R) -> R {
        let result = cx
            .update_window(self.window, |_, window, cx| {
                self.ws.update(cx, |this, cx| {
                    this.enter(window, cx);
                    f(this, window, cx)
                })
            })
            .unwrap();
        self.draw(cx);
        result
    }

    pub(super) fn press(&self, key: &'static str, cx: &mut App) {
        let key = Keystroke::parse(key).unwrap();
        cx.update_window(self.window, |_, window, cx| {
            window.dispatch_keystroke(key.clone(), cx);
            window.dispatch_event(gpui::PlatformInput::KeyUp(KeyUpEvent { keystroke: key }), cx);
        })
        .unwrap();
        self.draw(cx);
    }

    /// Open a Session of `kind` without connecting it.
    pub(super) fn session(&self, kind: SessionKind, cx: &mut App) -> Entity<TerminalView> {
        let item = ItemKey::Host { project: "lab".into(), host: "web01".into() };
        self.with(cx, |this, window, cx| this.add_session(item, kind, "web01", window, cx))
    }

    fn typing_in_picker(&self, cx: &mut App) -> bool {
        self.with(cx, |this, window, cx| match &this.w.overlay {
            Some(Overlay::Picker { query, .. }) => query.focus_handle(cx).contains_focused(window, cx),
            _ => false,
        })
    }

    fn has_keyboard(&self, view: &Entity<TerminalView>, cx: &mut App) -> bool {
        self.with(cx, |_, window, cx| view.read(cx).focus_handle(cx).contains_focused(window, cx))
    }
}

#[test]
fn shortcuts_work_in_a_window_that_shows_no_session() {
    Probe::run(|probe, cx| {
        probe.press("ctrl-shift-k", cx);
        assert!(probe.typing_in_picker(cx));
    });
}

/// Drawn, that is: a field that isn't on screen takes no text.
#[test]
fn a_dialog_shows_over_a_full_screen_desktop() {
    Probe::run(|probe, cx| {
        probe.with(cx, |this, window, cx| {
            this.open_desktop("lab", "web01", Protocol::Vnc, window, cx);
            window.toggle_fullscreen();
        });
        assert!(probe.with(cx, |_, window, _| window.is_fullscreen()));
        probe.with(cx, |this, window, cx| this.open_picker(window, cx));
        probe.press("w", cx);
        let typed = probe.with(cx, |this, _, cx| match &this.w.overlay {
            Some(Overlay::Picker { query, .. }) => query.read(cx).value().to_string(),
            _ => String::new(),
        });
        assert_eq!(typed, "w");
    });
}

pub(super) fn ssh() -> SessionKind {
    SessionKind::Ssh { host_id: "web01".into() }
}

/// The form's Name field had the keyboard, and the Port forwards page doesn't draw it.
#[test]
fn escape_closes_a_form_opened_on_a_page_without_its_name() {
    Probe::run(|probe, cx| {
        probe.with(cx, |this, window, cx| this.open_host_forwards("lab".into(), "web01".into(), window, cx));
        assert!(probe.with(cx, |this, _, _| this.w.overlay.is_some()));
        probe.press("escape", cx);
        assert!(probe.with(cx, |this, _, _| this.w.overlay.is_none()));
    });
}

#[test]
fn a_question_keeps_the_keyboard_from_the_session_behind_it() {
    Probe::run(|probe, cx| {
        let terminal = probe.session(ssh(), cx);
        assert!(probe.has_keyboard(&terminal, cx));
        probe.with(cx, |this, _, cx| this.confirm_delete_host("web01".into(), cx));
        assert!(!probe.has_keyboard(&terminal, cx), "Enter would run a command behind the question");
        probe.press("escape", cx);
        assert!(probe.with(cx, |this, _, _| this.w.overlay.is_none()));
        assert!(probe.has_keyboard(&terminal, cx));
    });
}

#[test]
fn escape_still_leaves_settings_after_a_question_there() {
    Probe::run(|probe, cx| {
        let terminal = probe.session(ssh(), cx);
        probe.with(cx, |this, window, cx| {
            this.open_settings(SettingsSection::Security, window, cx);
            // As every answered question ends.
            this.focus_active(window, cx);
        });
        probe.press("escape", cx);
        assert!(probe.with(cx, |this, _, _| this.w.page == Page::Sessions));
        assert!(probe.has_keyboard(&terminal, cx));
    });
}

#[test]
fn files_that_connect_dont_take_the_keyboard_from_a_dialog() {
    Probe::run(|probe, cx| {
        let log = probe.session(SessionKind::Files { host_id: "web01".into() }, cx);
        assert!(probe.has_keyboard(&log, cx));
        probe.with(cx, |this, window, cx| this.open_picker(window, cx));
        assert!(probe.typing_in_picker(cx));
        probe.with(cx, |_, _, cx| log.update(cx, |view, cx| view.set_status(Status::Connected, cx)));
        assert!(probe.typing_in_picker(cx));
    });
}

#[test]
fn files_take_the_keyboard_from_their_connection_log() {
    Probe::run(|probe, cx| {
        let log = probe.session(SessionKind::Files { host_id: "web01".into() }, cx);
        probe.with(cx, |_, _, cx| log.update(cx, |view, cx| view.set_status(Status::Connected, cx)));
        assert!(probe.with(cx, |this, window, cx| {
            let browser = this.active_entry().and_then(|e| e.ui.browser.clone()).unwrap();
            browser.read(cx).focus_handle(cx).contains_focused(window, cx)
        }));
    });
}

/// Unlocking the vault later mustn't save whichever form is open by then.
#[test]
fn a_form_closed_while_it_waits_for_the_vault_waits_no_more() {
    Probe::run(|probe, cx| {
        probe.with(cx, |this, window, cx| {
            this.open_new_host("lab".into(), window, cx);
            this.pending.push((this.w.id, Pending::Form));
            this.show_unlock("Jump host passwords are saved in your vault, encrypted.", window, cx);
        });
        probe.with(cx, |this, window, cx| this.cancel_overlay(window, cx));
        probe.with(cx, |this, _, _| {
            assert!(this.w.overlay.is_none());
            assert!(this.pending.is_empty());
            assert!(this.w.unlock.is_none(), "nothing waits for the popover");
        });
    });
}

/// Settings opened first in a window closed since: what is typed there in another is still saved.
#[test]
fn settings_fields_work_once_the_window_they_were_made_in_is_closed() {
    Probe::run(|probe, cx| {
        probe.with(cx, |this, window, cx| this.new_window(window, cx));
        let other = probe.with(cx, |this, _, _| this.parked[0].handle);
        let ws = probe.ws.clone();
        other
            .update(cx, |_, window, cx| {
                ws.update(cx, |this, cx| {
                    this.enter(window, cx);
                    this.open_settings(SettingsSection::Security, window, cx);
                });
                window.remove_window();
            })
            .unwrap();
        probe.with(cx, |this, window, cx| {
            this.open_settings(SettingsSection::Security, window, cx);
            let field = this.ssh_agent_input.clone().unwrap();
            field.update(cx, |field, cx| {
                field.set_value("none", window, cx);
                cx.emit(InputEvent::PressEnter { secondary: false, shift: false });
            });
        });
        assert_eq!(probe.with(cx, |this, _, _| this.settings.ssh_agent.clone()), "none");
    });
}

/// What is asked for from a Session, or waits for the vault, follows its Host to another Project.
#[test]
fn a_host_moved_to_another_project_takes_its_desktop_and_what_waits_along() {
    use super::split::{DraggedItem, DropTarget};
    Probe::run(|probe, cx| {
        let desktop = probe.with(cx, |this, window, cx| {
            let mut library = this.library.clone();
            let mut other = Project::new("Other", "red", "folder");
            other.id = "other".into();
            library.projects.push(other);
            this.commit_library(library).unwrap();
            this.open_desktop("lab", "web01", Protocol::Vnc, window, cx);
            let open = Pending::Open { project_id: "lab".into(), host_id: "web01".into(), protocol: Protocol::Ssh, shown: None };
            this.pending.push((this.w.id, open));
            let key = ItemKey::Host { project: "lab".into(), host: "web01".into() };
            let dragged = DraggedItem { key, session: None, label: "web01".into(), icon: "server".into(), color: gpui::white() };
            this.w.drop_target = Some(DropTarget::Project { id: "other".into(), row: 0 });
            this.drop_on_project("other", &dragged, cx);
            assert!(this.library.projects[0].hosts.is_empty(), "moved");
            this.sessions.active().unwrap()
        });
        probe.with(cx, |this, _, _| {
            assert!(matches!(&this.pending[..], [(_, Pending::Open { project_id, .. })] if project_id == "other"));
            this.pending.clear();
            // Where its "Open SSH session" and "Edit host" go.
            assert_eq!(this.project_of(desktop), "other");
        });
    });
}
