//! Serial Ports (ADR 0021): the sidebar's Serial section, their Sessions, their menus and the
//! port settings dialog.

use super::*;
use crate::model::Unreadable;
use crate::serial::{self, Backspace, DetectedPort, Enter, FlowControl, Parity, SerialConfig, SerialFile, StopBits, short_name};
use crate::session::serial::{NOT_PLUGGED_IN, UNPLUGGED};

/// How often the ports are looked up: `serialport` can't tell when a cable is plugged in.
/// Starts after first paint and uses a quieter cadence when no serial ports are in use.
const DETECT_STARTUP_DELAY: Duration = Duration::from_millis(600);
const DETECT_EVERY: Duration = Duration::from_secs(2);
const DETECT_IDLE: Duration = Duration::from_secs(4);

/// A Serial Port as the sidebar lists it: a Saved Serial Port, a port detected now, or one
/// opened by name whose Session is still open.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SerialItem {
    /// The Saved Serial Port it is.
    pub(super) saved: Option<String>,
    /// The saved name, or the port's own: "COM3", "ttyUSB0".
    pub(super) name: String,
    /// What it is opened as: "COM3", "/dev/ttyUSB0". Empty for quick connect's "Serial
    /// port…", which asks for one.
    pub(super) port: String,
    /// The adapter's product name, when it says one.
    pub(super) product: Option<String>,
    /// What its settings are remembered by (see `DetectedPort::cable`).
    pub(super) cable: String,
    /// It is on this PC now.
    pub(super) present: bool,
    /// Its saved cable or port isn't there now: dimmed, and a click waits for it.
    pub(super) unplugged: bool,
}

impl SerialItem {
    pub(super) fn key(&self) -> ItemKey {
        ItemKey::Serial { key: self.saved.clone().unwrap_or_else(|| self.cable.clone()) }
    }

    /// A port typed into quick connect that isn't detected.
    fn by_name(port: &str) -> Self {
        let port = port.trim().to_string();
        Self {
            saved: None,
            name: short_name(&port).to_string(),
            cable: serial::cable_of_name(&port),
            port,
            product: None,
            present: false,
            unplugged: false,
        }
    }

    /// What its row shows after its name: the adapter, or the port a saved one is on.
    pub(super) fn detail(&self) -> Option<String> {
        if self.unplugged {
            return Some("Not plugged in".into());
        }
        match &self.saved {
            Some(_) => Some(short_name(&self.port).to_string()),
            None => self.product.clone(),
        }
    }

    fn kind(&self) -> SessionKind {
        SessionKind::Serial { port: self.port.clone(), cable: self.cable.clone(), saved: self.saved.clone() }
    }
}

/// The Serial Ports Komando knows of: those saved and remembered in `serial.toml`, and those
/// on this PC now.
pub(super) struct SerialPorts {
    file: SerialFile,
    /// `serial.toml` when it was left as it is at start (as for `Workspace::library_read_only`).
    held: Option<crate::model::Held>,
    detected: Vec<DetectedPort>,
    /// Ports not detected that exist all the same, looked up by name: saved ones and those
    /// with a Session open (`/dev/ttyS0`, a Bluetooth port).
    existing: Vec<String>,
}

impl SerialPorts {
    pub(super) fn load(dir: &Path) -> (Self, Option<Unreadable>) {
        let (file, unreadable) = SerialFile::load(dir);
        let held = unreadable.as_ref().and_then(|u| u.in_place.clone());
        (Self { file, held, detected: vec![], existing: vec![] }, unreadable)
    }

    fn detected(&self, port: &str) -> Option<&DetectedPort> {
        self.detected.iter().find(|d| serial::same_port(&d.name, port))
    }

    fn present(&self, port: &str) -> bool {
        self.detected(port).is_some() || self.existing.iter().any(|e| serial::same_port(e, port))
    }
}

/// Whether a port that isn't detected is there all the same. Windows lists every port it has,
/// so only a Unix device file can be.
fn exists(port: &str) -> bool {
    cfg!(unix) && port.starts_with("/dev/") && Path::new(port).exists()
}

/// What a query typed into quick connect names as a port to open on this system: "COM5"
/// (however it is typed) on Windows, "/dev/ttyS0" elsewhere.
fn typed_port(query: &str) -> Option<String> {
    typed_port_on(query, cfg!(windows))
}

fn typed_port_on(query: &str, windows: bool) -> Option<String> {
    let query = query.trim();
    if windows {
        let com = query.len() > 3 && query.is_char_boundary(3) && query[..3].eq_ignore_ascii_case("COM") && query[3..].chars().all(|c| c.is_ascii_digit());
        com.then(|| query.to_ascii_uppercase())
    } else {
        (query.starts_with("/dev/") && query.len() > 5).then(|| query.to_string())
    }
}

impl Workspace {
    /// The Serial section's items: the Saved Serial Ports, then the ports detected that none
    /// of them opens, then ports opened by name whose Session is still open.
    pub(super) fn serial_items(&self) -> Vec<SerialItem> {
        let ports = &self.serial;
        let mut items: Vec<SerialItem> = ports
            .file
            .saved
            .iter()
            .map(|saved| {
                let detected = ports.detected.iter().find(|d| ports.file.saved_for(d).is_some_and(|s| s.id == saved.id));
                let port = detected.map_or_else(|| saved.port.clone(), |d| d.name.clone());
                // One saved by its cable is there only with that cable; one saved by name, while
                // the name is.
                let present = detected.is_some() || (saved.cable.is_none() && ports.present(&saved.port));
                SerialItem {
                    saved: Some(saved.id.clone()),
                    name: saved.name.clone(),
                    cable: saved.cable.clone().or_else(|| detected.map(|d| d.cable.clone())).unwrap_or_else(|| serial::cable_of_name(&port)),
                    port,
                    product: detected.and_then(|d| d.product.clone()),
                    present,
                    unplugged: !present,
                }
            })
            .collect();
        // A port opened by name before it was detected stays listed as its Session.
        let opened_by_name = |name: &str| {
            self.sessions.iter().any(|s| {
                matches!(s.kind(), SessionKind::Serial { port, cable, saved: None } if cable.starts_with("port:") && serial::same_port(port, name))
            })
        };
        for port in ports.detected.iter().filter(|d| ports.file.saved_for(d).is_none() && !opened_by_name(&d.name)) {
            items.push(SerialItem {
                saved: None,
                name: short_name(&port.name).to_string(),
                port: port.name.clone(),
                product: port.product.clone(),
                cable: port.cable.clone(),
                present: true,
                unplugged: false,
            });
        }
        for entry in self.sessions.iter() {
            let SessionKind::Serial { port, cable, .. } = entry.kind() else { continue };
            if items.iter().any(|item| item.key() == *entry.item()) {
                continue;
            }
            let present = ports.present(port);
            // A cable pulled out: its port's name may come back as another's.
            let by_name = cable.starts_with("port:");
            items.push(SerialItem {
                saved: None,
                name: short_name(port).to_string(),
                port: port.clone(),
                product: None,
                cable: cable.clone(),
                present: present && by_name,
                unplugged: !by_name,
            });
        }
        items
    }

    pub(super) fn serial_item(&self, key: &ItemKey) -> Option<SerialItem> {
        self.serial_items().into_iter().find(|item| item.key() == *key)
    }

    /// The settings a port opens with: its Saved Serial Port's, or those its cable was last
    /// used with.
    pub(super) fn serial_config(&self, saved: Option<&str>, cable: &str) -> SerialConfig {
        match saved.and_then(|id| self.serial.file.saved(id)) {
            Some(saved) => saved.config,
            None => self.serial.file.settings_for(cable),
        }
    }

    fn item_config(&self, item: &SerialItem) -> SerialConfig {
        self.serial_config(item.saved.as_deref(), &item.cable)
    }

    /// Look the ports up every few seconds, off the UI thread.
    pub(super) fn watch_serial_ports(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Keep SetupAPI / `/sys/class/tty` enumeration off the startup critical path.
            cx.background_executor().timer(DETECT_STARTUP_DELAY).await;
            loop {
                let Ok((names, bluetooth)) = this.update(cx, |this, _| (this.serial_names(), this.settings.detect_bluetooth_serial)) else { break };
                let found = cx
                    .background_executor()
                    .spawn(async move { (serial::detect(bluetooth), names.into_iter().filter(|name| exists(name)).collect::<Vec<_>>()) })
                    .await;
                let Ok(active) = this.update(cx, |this, cx| {
                    this.serial_ports_found(found, cx);
                    !this.serial.detected.is_empty()
                        || !this.serial.file.saved.is_empty()
                        || this.sessions.iter().any(|s| matches!(s.kind(), SessionKind::Serial { .. }))
                }) else {
                    break;
                };
                cx.background_executor().timer(if active { DETECT_EVERY } else { DETECT_IDLE }).await;
            }
        })
        .detach();
    }

    /// The ports to look up by name: those saved by name and those with a Session open.
    fn serial_names(&self) -> Vec<String> {
        let saved = self.serial.file.saved.iter().filter(|s| s.cable.is_none()).map(|s| s.port.clone());
        let open = self.sessions.iter().filter_map(|s| match s.kind() {
            SessionKind::Serial { port, .. } => Some(port.clone()),
            _ => None,
        });
        saved.chain(open).collect()
    }

    fn serial_ports_found(&mut self, (detected, existing): (Vec<DetectedPort>, Vec<String>), cx: &mut Context<Self>) {
        if detected != self.serial.detected || existing != self.serial.existing {
            self.serial.detected = detected;
            self.serial.existing = existing;
            cx.notify();
        }
        // A Session that ended as its cable was pulled out, or waits for it, connects when it
        // is back. Looked at on every lookup, not only on a change: a cable pulled out and
        // plugged back in between two lookups changes nothing in the list.
        let items = self.serial_items();
        let back: Vec<usize> = self
            .sessions
            .iter()
            .filter(|s| matches!(s.status(), Status::Disconnected(why) if why == UNPLUGGED || why == NOT_PLUGGED_IN))
            .filter(|s| items.iter().any(|item| item.key() == *s.item() && item.present))
            .map(|s| s.id())
            .collect();
        for id in back {
            self.restart_terminal(id, cx);
            cx.notify();
        }
    }

    /// A new connection in a terminal Session, without moving the keyboard focus.
    fn restart_terminal(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.sessions.get(id) else { return };
        let (Some(view), kind) = (entry.ui.view.terminal().cloned(), entry.kind().clone()) else { return };
        view.update(cx, |v, _| v.close_for_reconnect());
        self.start_backend(&view, &kind, None, cx);
    }

    /// Start a Serial Session's backend in `view`: on the port its cable is on now, or, with
    /// the cable out, waiting for it.
    pub(super) fn start_serial(&mut self, view: &Entity<TerminalView>, kind: &SessionKind, cx: &mut Context<Self>) {
        let SessionKind::Serial { port, cable, saved } = kind else { return };
        let (term, proxy) = {
            let v = view.read(cx);
            (v.term(), v.proxy().attempt())
        };
        view.update(cx, |v, _| v.begin_connect(None, vec![], true));
        let key = ItemKey::Serial { key: saved.clone().unwrap_or_else(|| cable.clone()) };
        let item = self.serial_item(&key);
        let config = self.serial_config(saved.as_deref(), cable);
        let port = item.as_ref().map_or_else(|| port.clone(), |item| item.port.clone());
        // One saved by name may be there before the next lookup lists it.
        let waits = item.is_some_and(|item| item.unplugged && !(item.cable.starts_with("port:") && exists(&port)));
        if waits {
            session::serial::wait_for_cable(&port, term, proxy);
            return;
        }
        let sink = session::serial::spawn(port, config, term, proxy);
        view.update(cx, |v, cx| {
            v.attach(sink);
            v.set_status(Status::Connecting, cx);
        });
    }

    /// Open a Serial Port's Session, or show the one it has: a port takes one program at a
    /// time. Quick connect's "Serial port…" and a port typed there that isn't detected ask
    /// for the settings first.
    pub(super) fn open_serial(&mut self, item: Arc<SerialItem>, window: &mut Window, cx: &mut Context<Self>) {
        // Its own Session, or any on the port it is on now, however that was opened.
        let on_port = || {
            self.sessions
                .iter()
                // A Session with a cable of its own only for that cable: the port it opened on
                // may be another cable's by now.
                .find(|s| {
                    matches!(s.kind(), SessionKind::Serial { port, cable, .. }
                        if item.present && serial::same_port(port, &item.port) && (cable.starts_with("port:") || *cable == item.cable))
                })
                .map(|s| s.id())
        };
        if let Some(id) = self.sessions.item_session(&item.key()).or_else(on_port) {
            self.show_session(id, window, cx);
            return;
        }
        if item.port.is_empty() || (item.saved.is_none() && !item.present && !item.unplugged) {
            self.open_serial_settings((!item.port.is_empty()).then(|| (*item).clone()), SerialFocus::Port, window, cx);
            return;
        }
        let view = self.add_session(item.key(), item.kind(), &item.name, window, cx);
        self.start_when_sized(&view, cx);
    }

    fn save_serial(&mut self, cx: &mut Context<Self>) {
        if let Some(held) = &self.serial.held {
            self.show_toast(format!("Serial port settings aren't saved: {} {}. {}.", SerialFile::FILE, held.why(), held.remedy()), cx);
        } else if let Err(err) = self.serial.file.save(&self.data_dir) {
            self.show_toast(format!("Couldn't save serial port settings: {err:#}"), cx);
        }
    }

    /// New settings for a port: kept in its Saved Serial Port or for its cable, and applied at
    /// once to its open Session.
    fn set_serial_config(&mut self, item: &SerialItem, config: SerialConfig, cx: &mut Context<Self>) {
        let before = self.item_config(item);
        self.keep_serial_config(item, config, cx);
        if before != config {
            self.apply_serial_config(&item.key(), config, cx);
        }
    }

    fn keep_serial_config(&mut self, item: &SerialItem, config: SerialConfig, cx: &mut Context<Self>) {
        match item.saved.as_ref().and_then(|id| self.serial.file.saved.iter_mut().find(|s| s.id == *id)) {
            Some(saved) => saved.config = config,
            None => self.serial.file.remember(&item.cable, config),
        }
        self.save_serial(cx);
        cx.notify();
    }

    /// Set the item's connected port to `config`.
    fn apply_serial_config(&mut self, key: &ItemKey, config: SerialConfig, cx: &mut Context<Self>) {
        for entry in self.sessions.of(key).filter(|s| s.is_live()) {
            if let Some(sink) = entry.ui.view.terminal().and_then(|view| view.read(cx).sink()) {
                sink.configure_serial(config);
            }
        }
    }

    pub(super) fn set_serial_speed(&mut self, key: &ItemKey, speed: u32, cx: &mut Context<Self>) {
        let Some(item) = self.serial_item(key) else { return };
        let config = SerialConfig { speed, ..self.item_config(&item) };
        self.set_serial_config(&item, config, cx);
    }

    pub(super) fn send_break(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(sink) = self.sessions.get(id).and_then(|s| s.ui.view.terminal()).and_then(|view| view.read(cx).sink()) {
            sink.send_break();
        }
    }

    /// Its open Sessions now belong to the item under its new key: saved to the sidebar, or
    /// removed from it.
    fn move_serial_sessions(&mut self, from: &ItemKey, to: &SerialItem) {
        self.sessions.move_item(from, &to.key(), &to.name, Some(to.kind()));
    }

    fn remove_saved_serial(&mut self, key: &ItemKey, cx: &mut Context<Self>) {
        let Some(item) = self.serial_item(key) else { return };
        let Some(id) = item.saved.clone() else { return };
        // Its settings stay with its cable, plugged in or not.
        let config = self.item_config(&item);
        self.serial.file.remember(&item.cable, config);
        self.serial.file.remove_saved(&id);
        self.save_serial(cx);
        let unsaved = SerialItem { saved: None, name: short_name(&item.port).to_string(), unplugged: false, ..item };
        self.move_serial_sessions(key, &unsaved);
        cx.notify();
    }

    /// What a Serial Port's menus add, on its row and its tab: Send break, its speed and
    /// settings, and saving it to the sidebar.
    pub(super) fn serial_menu_items(
        &self,
        key: &ItemKey,
        cx: &mut Context<Self>,
    ) -> Option<impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static + use<>> {
        let item = self.serial_item(key)?;
        let speed = self.item_config(&item).speed;
        let live = self.sessions.of(key).find(|s| matches!(s.status(), Status::Connected)).map(|s| s.id());
        let ws = cx.entity().downgrade();
        let key = key.clone();
        let saved = item.saved.is_some();
        Some(move |mut menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            menu = menu.separator();
            if let Some(id) = live {
                menu = menu.item(menu_item("Send break", Some("zap"), &ws, move |this, _, cx| this.send_break(id, cx)));
            }
            let (ws_speed, key_speed) = (ws.clone(), key.clone());
            menu = menu.submenu("Speed", window, cx, move |mut menu, _, _| {
                for preset in serial::SPEEDS {
                    let key = key_speed.clone();
                    menu = menu.item(
                        menu_item(preset.to_string(), None, &ws_speed, move |this, _, cx| this.set_serial_speed(&key, preset, cx))
                            .checked(preset == speed),
                    );
                }
                let key = key_speed.clone();
                let other = !serial::SPEEDS.contains(&speed);
                menu.separator().item(
                    menu_item(if other { format!("Other ({speed})…") } else { "Other…".into() }, None, &ws_speed, move |this, window, cx| {
                        let item = this.serial_item(&key);
                        this.open_serial_settings(item, SerialFocus::Speed, window, cx)
                    })
                    .checked(other),
                )
            });
            let settings_key = key.clone();
            menu = menu.item(menu_item("Port settings…", Some("settings-2"), &ws, move |this, window, cx| {
                let item = this.serial_item(&settings_key);
                this.open_serial_settings(item, SerialFocus::None, window, cx)
            }));
            let save_key = key.clone();
            menu = menu.separator();
            if saved {
                menu.item(menu_item("Remove from sidebar", None, &ws, move |this, _, cx| this.remove_saved_serial(&save_key, cx)))
            } else {
                menu.item(menu_item("Save to sidebar…", Some("pin"), &ws, move |this, window, cx| {
                    let item = this.serial_item(&save_key);
                    this.open_serial_settings(item, SerialFocus::Name, window, cx)
                }))
            }
        })
    }
}

// ---- the port settings dialog ------------------------------------------------------------

/// Which field the settings dialog opens on.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum SerialFocus {
    None,
    Port,
    Speed,
    Name,
}

/// The port settings dialog, as PuTTY's Serial panel with its terminal options: for a port
/// in the sidebar, or one typed by name.
pub(super) struct SerialForm {
    /// The port it is for; `None` when one is typed.
    item: Option<SerialItem>,
    port: Entity<InputState>,
    speed: Entity<InputState>,
    paste_delay: Entity<InputState>,
    name: Entity<InputState>,
    /// The choices made with buttons; the speed and pause are read from their fields.
    config: SerialConfig,
    /// Save it to the sidebar (one not saved yet).
    save: bool,
    /// A choice was made with a button: a port typed afterwards keeps it rather than taking
    /// its remembered settings.
    touched: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    fn serial_form(&mut self) -> Option<&mut SerialForm> {
        match &mut self.w.overlay {
            Some(Overlay::SerialForm(form)) => Some(form),
            _ => None,
        }
    }

    pub(super) fn open_serial_settings(&mut self, item: Option<SerialItem>, focus: SerialFocus, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open(cx) {
            return;
        }
        let config = match &item {
            Some(item) if item.saved.is_some() || item.present || item.unplugged => self.item_config(item),
            Some(item) => self.typed_port_config(&item.port),
            None => SerialConfig::default(),
        };
        let input = |value: String, placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let example = if cfg!(windows) { "COM3" } else if cfg!(target_os = "macos") { "/dev/cu.usbserial-A10K" } else { "/dev/ttyUSB0" };
        let port = input(item.as_ref().map(|i| i.port.clone()).unwrap_or_default(), example, window, cx);
        let speed = input(config.speed.to_string(), "9600", window, cx);
        let paste_delay = input(config.paste_delay_ms.to_string(), "0", window, cx);
        // A port not saved yet is named after its port unless given a name.
        let name = input(item.as_ref().filter(|i| i.saved.is_some()).map(|i| i.name.clone()).unwrap_or_default(), "Core switch console", window, cx);
        let mut subscriptions = vec![];
        for field in [&port, &speed, &paste_delay, &name] {
            subscriptions.push(cx.subscribe_entered(field, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_serial_form(window, cx),
                InputEvent::Change => {
                    if let Some(form) = this.serial_form() {
                        form.error = None;
                    }
                    cx.notify();
                }
                _ => {}
            }));
        }
        subscriptions.push(cx.subscribe_entered(&port, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Change = event {
                this.serial_port_typed(window, cx);
            }
        }));
        let save = focus == SerialFocus::Name && item.as_ref().is_some_and(|i| i.saved.is_none());
        // A port typed by name stays in its field, to be corrected.
        let item = item.filter(|i| !i.port.is_empty() && (i.present || i.unplugged || i.saved.is_some() || self.sessions.of(&i.key()).next().is_some()));
        let field = match focus {
            SerialFocus::Port if item.is_none() => Some(&port),
            SerialFocus::Speed => Some(&speed),
            SerialFocus::Name => Some(&name),
            _ => None,
        };
        match field {
            Some(field) => field.update(cx, |f, cx| f.focus(window, cx)),
            None => window.focus(&self.w.focus, cx),
        }
        self.w.overlay = Some(Overlay::SerialForm(Box::new(SerialForm {
            item,
            port,
            speed,
            paste_delay,
            name,
            config,
            save,
            touched: false,
            error: None,
            _subscriptions: subscriptions,
        })));
        cx.notify();
    }

    /// The settings a typed port opens with: those of the port in the sidebar on it, else
    /// those remembered for its name.
    fn typed_port_config(&self, port: &str) -> SerialConfig {
        let port = port.trim();
        if port.is_empty() {
            return SerialConfig::default();
        }
        let items = self.serial_items();
        let listed = items.iter().find(|i| !i.unplugged && serial::same_port(&i.port, port));
        listed.map_or_else(|| self.serial.file.settings_for(&serial::cable_of_name(port)), |item| self.item_config(item))
    }

    /// A port typed into the dialog: its remembered settings show, unless some were chosen.
    fn serial_port_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::SerialForm(form)) = &self.w.overlay else { return };
        if form.item.is_some() || form.touched {
            return;
        }
        let config = self.typed_port_config(&form.port.read(cx).value());
        let Some(form) = self.serial_form() else { return };
        // The speed and pause follow too, unless they were edited.
        let (speed, delay) = (form.speed.clone(), form.paste_delay.clone());
        let old = form.config;
        form.config = config;
        if speed.read(cx).value().trim() == old.speed.to_string() {
            speed.update(cx, |f, cx| f.set_value(config.speed.to_string(), window, cx));
        }
        if delay.read(cx).value().trim() == old.paste_delay_ms.to_string() {
            delay.update(cx, |f, cx| f.set_value(config.paste_delay_ms.to_string(), window, cx));
        }
        cx.notify();
    }

    /// A common speed picked from the menu beside the field. As typing one does, it answers a
    /// complaint; setting the field reports no change to clear it.
    fn pick_serial_speed(&mut self, speed: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = self.serial_form() {
            form.error = None;
            let field = form.speed.clone();
            field.update(cx, |f, cx| f.set_value(speed.to_string(), window, cx));
        }
        cx.notify();
    }

    pub(super) fn submit_serial_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::SerialForm(form)) = &self.w.overlay else { return };
        let typed = form.port.read(cx).value().trim().to_string();
        let port = form.item.as_ref().map_or(typed, |item| item.port.clone());
        let speed = form.speed.read(cx).value().trim().to_string();
        let delay = form.paste_delay.read(cx).value().trim().to_string();
        let name = form.name.read(cx).value().trim().to_string();
        let (item, save) = (form.item.clone(), form.save);
        let mut config = form.config;
        let error = if port.is_empty() {
            Some("Enter the port to open, such as COM3 or /dev/ttyUSB0.".to_string())
        } else {
            match (speed.parse::<u32>(), delay.parse::<u32>()) {
                (Ok(speed), _) if !(50..=4_000_000).contains(&speed) => Some("Enter a speed from 50 to 4000000 bits per second.".into()),
                (Err(_), _) => Some("Enter the speed in bits per second, such as 9600 or 115200.".into()),
                (_, Ok(delay)) if delay > 5000 => Some("Enter a pause of up to 5000 milliseconds.".into()),
                (_, Err(_)) if !delay.is_empty() => Some("Enter the pause in milliseconds, or 0 for none.".into()),
                (Ok(speed), delay) => {
                    config.speed = speed;
                    config.paste_delay_ms = delay.unwrap_or(0);
                    None
                }
            }
        };
        if let Some(error) = error {
            if let Some(form) = self.serial_form() {
                form.error = Some(error);
            }
            cx.notify();
            return;
        }
        // A typed port that is in the sidebar is that one: the one on it now, not a saved one
        // last seen there.
        let mut item = item
            .or_else(|| self.serial_items().into_iter().find(|i| !i.unplugged && serial::same_port(&i.port, &port)))
            .unwrap_or_else(|| SerialItem::by_name(&port));
        // Compared with what it is set to below, to set its open port only on a change.
        let before = self.item_config(&item);
        let saved_now = item.saved.is_some();
        if saved_now
            && !name.is_empty()
            && name != item.name
            && let Some(saved) = item.saved.as_ref().and_then(|id| self.serial.file.saved.iter_mut().find(|s| s.id == *id))
        {
            saved.name = name.clone();
            item.name = name.clone();
            self.sessions.relabel(&item.key(), &name);
            // Saved below with its settings.
        }
        if save && !saved_now {
            let old = item.key();
            let name = if name.is_empty() { short_name(&port).to_string() } else { name };
            // Saved by its cable when it has one: it opens wherever that is plugged in.
            let cable = self.serial.detected(&port).map(|d| d.cable.clone()).or_else(|| (!item.cable.starts_with("port:")).then(|| item.cable.clone()));
            let id = self.serial.file.add_saved(&name, &port, cable, config);
            item = SerialItem { saved: Some(id), name, ..item };
            self.move_serial_sessions(&old, &item);
        }
        self.keep_serial_config(&item, config, cx);
        let key = item.key();
        if before != config {
            self.apply_serial_config(&key, config, cx);
        }
        self.close_overlay(window, cx);
        match self.sessions.item_session(&key) {
            // Reconnected if it dropped.
            Some(id) => self.show_session(id, window, cx),
            None => {
                let view = self.add_session(key, item.kind(), &item.name, window, cx);
                self.start_when_sized(&view, cx);
            }
        }
    }

    pub(super) fn render_serial_form(&self, form: &SerialForm, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        use super::settings::{group, setting_row, settings_block};
        let config = form.config;
        let open = form.item.as_ref().is_some_and(|item| self.sessions.of(&item.key()).any(|s| s.is_live()));
        let (title, subtitle) = match &form.item {
            Some(item) => (
                item.name.clone(),
                match (&item.saved, &item.product) {
                    (Some(_), _) => format!("Saved serial port on {}", short_name(&item.port)),
                    (None, Some(product)) => product.clone(),
                    (None, None) => "Serial port".to_string(),
                },
            ),
            None => ("Open a serial port".to_string(), "Its settings are remembered for the next time.".to_string()),
        };
        let header = forms::form_header(badge("usb", p.brand, 32.).into_any_element(), title, subtitle, p);

        let set = |change: fn(&mut SerialConfig, usize)| {
            move |this: &mut Workspace, i: usize, _: &mut Window, cx: &mut Context<Workspace>| {
                if let Some(form) = this.serial_form() {
                    change(&mut form.config, i);
                    form.touched = true;
                }
                cx.notify();
            }
        };
        let detected: Vec<String> = self.serial.detected.iter().map(|d| short_name(&d.name).to_string()).collect();
        let port_hint = if detected.is_empty() { "No serial ports are detected now.".to_string() } else { format!("Detected now: {}.", detected.join(", ")) };
        let port_row = form.item.is_none().then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(setting_row(p, "Port", &port_hint, div().w(px(220.)).child(Input::new(&form.port)).into_any_element()))
                .into_any_element()
        });
        let speed_presets = {
            use gpui_component::button::Button;
            use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
            let ws = cx.entity().downgrade();
            let current = form.speed.read(cx).value().to_string();
            Button::new("serial-speed-presets")
                .accessibility_label("Common speeds")
                .bg(p.popover)
                .text_color(p.popover_text)
                .border_color(p.input)
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for preset in serial::SPEEDS {
                        let ws = ws.clone();
                        menu = menu.item(PopupMenuItem::new(preset.to_string()).checked(current == preset.to_string()).on_click(move |_, window, cx| {
                            let _ = ws.update(cx, |this, cx| {
                                this.pick_serial_speed(preset, window, cx);
                            });
                        }));
                    }
                    menu
                })
        };
        let speed_control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().w(px(110.)).child(Input::new(&form.speed)))
            .child(speed_presets)
            .into_any_element();
        let data_bits: Vec<(String, bool)> = (5..=8).map(|bits| (bits.to_string(), config.data_bits == bits)).collect();
        let connection = group(
            p,
            vec![
                setting_row(p, "Speed", "Bits per second. Most switch and router consoles use 9600.", speed_control),
                setting_row(p, "Data bits", "", segmented("serial-data-bits", &data_bits, p, cx, set(|c, i| c.data_bits = 5 + i as u8))),
                setting_row(
                    p,
                    "Parity",
                    "",
                    self.serial_choice("serial-parity", "Parity", config.parity, &Parity::ALL, Parity::label, Parity::unsupported, |c, v| c.parity = v, p, cx),
                ),
                setting_row(
                    p,
                    "Stop bits",
                    "",
                    self.serial_choice("serial-stop-bits", "Stop bits", config.stop_bits, &StopBits::ALL, StopBits::label, StopBits::unsupported, |c, v| c.stop_bits = v, p, cx),
                ),
                setting_row(
                    p,
                    "Flow control",
                    "",
                    self.serial_choice("serial-flow", "Flow control", config.flow, &FlowControl::ALL, FlowControl::label, FlowControl::unsupported, |c, v| c.flow = v, p, cx),
                ),
            ],
        );
        // What this system can't do, which its choices show switched off.
        let limits: Vec<&str> = Parity::ALL
            .iter()
            .filter_map(|v| v.unsupported())
            .chain(StopBits::ALL.iter().filter_map(|v| v.unsupported()))
            .chain(FlowControl::ALL.iter().filter_map(|v| v.unsupported()))
            .fold(vec![], |mut seen, reason| {
                if !seen.contains(&reason) {
                    seen.push(reason);
                }
                seen
            });
        let enter: Vec<(&str, bool)> = Enter::ALL.iter().map(|v| (v.label(), *v == config.enter)).collect();
        let backspace: Vec<(&str, bool)> = Backspace::ALL.iter().map(|v| (v.label(), *v == config.backspace)).collect();
        let toggle = |id: &'static str, label: &'static str, on: bool, flip: fn(&mut SerialConfig), cx: &mut Context<Self>| {
            switch(id.into(), label, on, p).on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                if let Some(form) = this.serial_form() {
                    flip(&mut form.config);
                    form.touched = true;
                }
                cx.notify();
            }))
        };
        let terminal = group(
            p,
            vec![
                setting_row(p, "Enter sends", "", segmented("serial-enter", &enter, p, cx, set(|c, i| c.enter = Enter::ALL[i]))),
                setting_row(p, "Backspace sends", "", segmented("serial-backspace", &backspace, p, cx, set(|c, i| c.backspace = Backspace::ALL[i]))),
                setting_row(
                    p,
                    "Add CR to each LF",
                    "For devices whose lines end with LF alone, which would step down without going back to the start.",
                    toggle("serial-implicit-cr", "Add CR to each LF", config.implicit_cr, |c| c.implicit_cr = !c.implicit_cr, cx).into_any_element(),
                ),
                setting_row(
                    p,
                    "Local echo",
                    "Show what you type, for devices that don't send it back.",
                    toggle("serial-echo", "Local echo", config.local_echo, |c| c.local_echo = !c.local_echo, cx).into_any_element(),
                ),
                setting_row(
                    p,
                    "Pause after each pasted line",
                    "Milliseconds. For consoles that drop characters when a configuration is pasted.",
                    div().w(px(80.)).child(Input::new(&form.paste_delay)).into_any_element(),
                ),
            ],
        );
        let saved = form.item.as_ref().is_some_and(|item| item.saved.is_some());
        let sidebar = if saved {
            group(p, vec![setting_row(p, "Name", "", div().w(px(220.)).child(Input::new(&form.name)).into_any_element())])
        } else {
            let save = form.save;
            let checkbox = crate::ui::widgets::labeled_checkbox("serial-save", "Save to the sidebar", save, p, {
                let ws = cx.entity().downgrade();
                move |_, window, cx| {
                    let _ = ws.update(cx, |this, cx| {
                        if let Some(form) = this.serial_form() {
                            form.save = !form.save;
                            if form.save {
                                let name = form.name.clone();
                                name.update(cx, |f, cx| f.focus(window, cx));
                            }
                        }
                        cx.notify();
                    });
                }
            });
            let mut rows = vec![
                stacked_hint(
                    checkbox.into_any_element(),
                    "Listed with its name while it is unplugged too. It opens wherever its cable is plugged in.",
                    p,
                ),
            ];
            if save {
                let hint = format!("Left empty, it is named {}.", form.item.as_ref().map_or("after its port", |i| i.name.as_str()));
                rows.push(setting_row(p, "Name", &hint, div().w(px(220.)).child(Input::new(&form.name)).into_any_element()));
            }
            group(p, rows)
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .pt(px(2.))
            .children(port_row.map(|row| group(p, vec![row])))
            .child(settings_block("Connection", p, connection))
            .when(!limits.is_empty(), |el| {
                el.child(div().mt(px(-12.)).px(px(2.)).text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(limits.join(" ")))
            })
            .child(settings_block("Terminal", p, terminal))
            .child(sidebar)
            .into_any_element();
        let ok = if open { "Apply" } else { "Open" };
        let footer = forms::form_footer("serial-form", ok, form.error.as_deref(), p, cx);
        forms::single_dialog("serial-form", "Serial port settings", header, body, footer)
    }

    /// A dropdown of one of the settings, its choices this system can't make switched off.
    #[allow(clippy::too_many_arguments)]
    fn serial_choice<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        name: &'static str,
        current: T,
        all: &'static [T],
        label: fn(T) -> &'static str,
        unsupported: fn(T) -> Option<&'static str>,
        set: fn(&mut SerialConfig, T),
        p: AppPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_component::button::Button;
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let ws = cx.entity().downgrade();
        Button::new(id)
            .min_w(px(130.))
            .accessibility_label(format!("{name}: {}", label(current)))
            .bg(p.popover)
            .text_color(p.popover_text)
            .border_color(p.input)
            .child(div().flex_1().child(label(current)))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(150.));
                for &value in all {
                    let ws = ws.clone();
                    let item = PopupMenuItem::new(label(value))
                        .checked(value == current)
                        .disabled(unsupported(value).is_some())
                        .on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |this, cx| {
                                if let Some(form) = this.serial_form() {
                                    set(&mut form.config, value);
                                    form.touched = true;
                                }
                                cx.notify();
                            });
                        });
                    menu = menu.item(item);
                }
                menu
            })
            .into_any_element()
    }
}

/// A control with an explanation below it, for a group's row.
fn stacked_hint(control: AnyElement, hint: &str, p: AppPalette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(control)
        .child(div().pl(px(24.)).text_size(px(12.)).line_height(px(17.)).text_color(p.text_muted).child(hint.to_string()))
        .into_any_element()
}

/// Quick connect's Serial results beyond the sidebar's ports: a port typed by name, and
/// "Serial port…" to open one with its settings.
impl Workspace {
    pub(super) fn serial_picker_extras(&self, query: &str, results: &[PickerResult]) -> Vec<PickerResult> {
        let mut extras = vec![];
        if let Some(port) = typed_port(query)
            && !results.iter().any(|r| matches!(&r.item, SidebarItem::Serial(item) if serial::same_port(&item.port, &port)))
        {
            let item = SerialItem::by_name(&port);
            extras.push(PickerResult {
                name: item.name.clone().into(),
                detail: "Serial port · Open with its settings…".into(),
                icon: "usb".into(),
                color: None,
                open: false,
                item: SidebarItem::Serial(Arc::new(item)),
            });
        }
        let needle = query.trim().to_lowercase();
        if extras.is_empty() && (needle.is_empty() || "serial port".contains(&needle) || "console".starts_with(&needle)) {
            let item = SerialItem { port: String::new(), ..SerialItem::by_name("") };
            extras.push(PickerResult {
                name: "Serial port…".into(),
                detail: "Open a port by its name, with its settings".into(),
                icon: "usb".into(),
                color: None,
                open: false,
                item: SidebarItem::Serial(Arc::new(item)),
            });
        }
        extras
    }
}

#[cfg(test)]
mod tests {
    use super::typed_port_on;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_speed_picked_from_the_menu_answers_the_complaint_about_it() {
        super::super::keyboard_tests::Probe::run(|probe, cx| {
            probe.with(cx, |this, window, cx| {
                this.open_serial_settings(None, super::SerialFocus::Port, window, cx);
                let form = this.serial_form().unwrap();
                let (port, speed) = (form.port.clone(), form.speed.clone());
                port.update(cx, |field, cx| field.set_value("/dev/ttyUSB9", window, cx));
                speed.update(cx, |field, cx| field.set_value("fast", window, cx));
                this.submit_serial_form(window, cx);
                assert!(this.serial_form().unwrap().error.as_deref().is_some_and(|error| error.starts_with("Enter the speed")));
                this.pick_serial_speed(115_200, window, cx);
                assert_eq!(speed.read(cx).value().as_ref(), "115200");
                assert_eq!(this.serial_form().unwrap().error, None);
            });
        });
    }

    #[test]
    fn a_typed_port_is_a_com_port_on_windows_and_a_device_elsewhere() {
        assert_eq!(typed_port_on("COM5", true).as_deref(), Some("COM5"));
        assert_eq!(typed_port_on(" com12 ", true).as_deref(), Some("COM12"));
        assert_eq!(typed_port_on("COM", true), None);
        assert_eq!(typed_port_on("compute01", true), None);
        assert_eq!(typed_port_on("cömpute", true), None);
        assert_eq!(typed_port_on("/dev/ttyS0", true), None);
        assert_eq!(typed_port_on("/dev/ttyS0", false).as_deref(), Some("/dev/ttyS0"));
        assert_eq!(typed_port_on("/dev/", false), None);
        assert_eq!(typed_port_on("COM5", false), None);
    }
}
