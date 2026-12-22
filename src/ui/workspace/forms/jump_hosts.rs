//! Jump Host rows, shared by both forms, and the route they add up to.

use super::*;

/// One Jump Host in a form's list: user, address and port side by side, and its password.
pub(in crate::ui::workspace) struct JumpRow {
    /// Tells rows apart in element ids while rows are added and removed.
    key: usize,
    pub(super) user: Entity<InputState>,
    pub(super) address: Entity<InputState>,
    pub(super) port: Entity<InputState>,
    /// A new password, typed after "Set password"; saved to the Vault with the form.
    pub(super) password: Entity<InputState>,
    /// The password field is shown. Closing it keeps what was typed.
    password_open: bool,
    /// The Credential it had when the form opened, kept unless replaced or removed.
    pub(super) saved: Option<CredentialId>,
    pub(super) remove_saved: bool,
}

/// A Jump Host read from a form row, before its new password (if any) is in the Vault.
pub(super) struct JumpEntry {
    pub(super) jump: JumpHost,
    pub(super) new_password: Option<String>,
}

/// One stop on the way to a Host, as the jump host page draws it.
pub(super) struct Hop {
    pub(super) icon: String,
    pub(super) label: String,
    /// Where it comes from, when not from this form ("project").
    pub(super) note: Option<&'static str>,
}

/// The Jump Hosts typed into a form, as stops: the address typed, else its number.
pub(super) fn typed_hops(rows: &[JumpRow], cx: &App) -> Vec<Hop> {
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            let address = row.address.read(cx).value().trim().to_string();
            let user = row.user.read(cx).value().trim().to_string();
            let label = match (user.is_empty(), address.is_empty()) {
                (_, true) => format!("Jump host {}", i + 1),
                (true, false) => address,
                (false, false) => format!("{user}@{address}"),
            };
            Hop { icon: "waypoints".into(), label, note: None }
        })
        .collect()
}

/// The way from this PC to the Host, one chip per stop, so the order of the jump hosts reads
/// at a glance. `end` is the Host itself, in its Project's color.
pub(super) fn route_preview(hops: Vec<Hop>, end: Hop, end_color: Hsla, hint: &str, p: AppPalette) -> AnyElement {
    let chip = |hop: &Hop, color: Hsla| {
        div()
            .h(px(30.))
            .max_w(px(220.))
            .pl(px(5.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(p.corner(9.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .child(badge(&hop.icon, color, 20.))
            .child(div().min_w_0().truncate().text_size(px(12.5)).text_color(p.text).child(hop.label.clone()))
            .when_some(hop.note, |el, note| el.child(div().flex_shrink_0().text_size(px(11.)).text_color(p.text_faint).child(note)))
    };
    let start = Hop { icon: "laptop".into(), label: "This PC".into(), note: None };
    let mut stops = vec![chip(&start, p.text_muted)];
    stops.extend(hops.iter().map(|hop| chip(hop, p.text_muted)));
    stops.push(chip(&end, end_color));
    let count = stops.len();
    let path = div().flex().flex_wrap().items_center().gap(px(6.)).children(stops.into_iter().enumerate().flat_map(|(i, stop)| {
        let arrow = (i + 1 < count).then(|| icon_el("chevron-right", 14., p.text_faint));
        std::iter::once(stop.into_any_element()).chain(arrow)
    }));
    div()
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .rounded(p.corner(12.))
        .bg(p.muted)
        .border_1()
        .border_color(p.border)
        .child(path)
        .child(hint_text(hint.into(), p))
        .into_any_element()
}

/// The Jump Hosts typed into a form, in order. Rows left completely empty are skipped.
pub(super) fn read_jump_rows(rows: &[JumpRow], cx: &App) -> Result<Vec<JumpEntry>, String> {
    let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
    let mut jumps = vec![];
    for (i, row) in rows.iter().enumerate() {
        let (user, address, port) = (text(&row.user), text(&row.address), text(&row.port));
        let password = row.password.read(cx).value().to_string();
        let saved = row.saved.clone().filter(|_| !row.remove_saved);
        if user.is_empty() && address.is_empty() && port.is_empty() && password.is_empty() && saved.is_none() {
            continue;
        }
        let n = i + 1;
        if address.is_empty() {
            return Err(format!("Type the host name or IP of jump host {n}, or remove it."));
        }
        let port = parse_port(&port).ok_or_else(|| format!("The port of jump host {n} is a number from 1 to 65535."))?;
        let new_password = (!password.is_empty()).then_some(password);
        let user = (!user.is_empty()).then_some(user);
        jumps.push(JumpEntry { jump: JumpHost { address, port, user, credential: saved }, new_password });
    }
    Ok(jumps)
}

impl Workspace {
    // ---- jump host list (both forms) ----------------------------------------------------

    /// A form row for a Jump Host, empty or filled from a saved one.
    pub(super) fn jump_row(&mut self, jump: Option<&JumpHost>, window: &mut Window, cx: &mut Context<Self>) -> JumpRow {
        let port = jump.filter(|j| j.port != 22).map(|j| j.port.to_string()).unwrap_or_default();
        let user = self.form_input("user", jump.and_then(|j| j.user.as_deref()).unwrap_or(""), window, cx);
        let address = self.form_input("host name or IP", jump.map_or("", |j| j.address.as_str()), window, cx);
        let port = self.form_input("22", &port, window, cx);
        let password = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Password"));
        let sub = cx.subscribe_entered(&password, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_form(window, cx);
            }
        });
        self._subscriptions.push(sub);
        self.next_jump_row += 1;
        JumpRow {
            key: self.next_jump_row,
            user,
            address,
            port,
            password,
            password_open: false,
            saved: jump.and_then(|j| j.credential.clone()),
            remove_saved: false,
        }
    }

    fn add_jump_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.jump_row(None, window, cx);
        let address = row.address.clone();
        if let Some(rows) = self.shared_form().map(|f| f.jumps) {
            rows.push(row);
            address.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    /// Change the row with `key`, if the form still has it.
    fn update_jump_row(&mut self, key: usize, change: impl FnOnce(&mut JumpRow)) {
        if let Some(row) = self.shared_form().map(|f| f.jumps).and_then(|rows| rows.iter_mut().find(|r| r.key == key)) {
            change(row);
        }
    }

    /// The Jump Hosts of a form, one row each, with a button to add another. The password
    /// button shows only its icon (its name is in its tooltip), so the address keeps room.
    pub(super) fn jump_list(&self, prefix: &'static str, rows: &[JumpRow], p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let (user_width, port_width, actions_width) = (110., 64., 70.);
        let column_label = |text: &'static str| div().text_size(px(11.5)).text_color(p.text_faint).child(text);
        let header = div()
            .flex()
            .gap(px(8.))
            .pl(px(22.))
            .child(column_label("User").w(px(user_width)).flex_shrink_0())
            .child(column_label("Host name or IP").flex_1().min_w_0())
            .child(column_label("Port").w(px(port_width)).flex_shrink_0())
            .child(div().w(px(actions_width)).flex_shrink_0());
        let any = !rows.is_empty();
        let rows = rows.iter().enumerate().map(|(i, row)| {
            let key = row.key;
            let has_saved = row.saved.is_some() && !row.remove_saved;
            let typed = !row.password.read(cx).value().is_empty();
            let (password_icon, password_label) =
                if has_saved || typed { ("check", "Password set") } else { ("key-round", "Set password") };
            let fields = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(14.)).flex_shrink_0().text_size(px(12.)).text_color(p.text_faint).child(format!("{}", i + 1)))
                .child(div().w(px(user_width)).flex_shrink_0().child(Input::new(&row.user)))
                .child(div().flex_1().min_w_0().child(Input::new(&row.address)))
                .child(div().w(px(port_width)).flex_shrink_0().child(Input::new(&row.port)))
                .child(
                    div()
                        .w(px(actions_width))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            icon_text_button((prefix, 100 + key * 4), password_icon, "", ButtonKind::Secondary, p)
                                .flex_1()
                                .px(px(10.))
                                .gap(px(0.))
                                .aria_label(format!("{password_label} for jump host {}", i + 1))
                                .tooltip(move |window, cx| Tooltip::new(password_label).build(window, cx))
                                .on_click(cx.listener_in(move |this, _: &ClickEvent, window, cx| {
                                    let mut focus = None;
                                    this.update_jump_row(key, |row| {
                                        row.password_open = !row.password_open;
                                        focus = row.password_open.then(|| row.password.clone());
                                    });
                                    if let Some(field) = focus {
                                        field.update(cx, |f, cx| f.focus(window, cx));
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button((prefix, 101 + key * 4), "x", p)
                                .aria_label(format!("Remove jump host {}", i + 1))
                                .tooltip(|window, cx| Tooltip::new("Remove jump host").build(window, cx))
                                .on_click(cx.listener_in(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(rows) = this.shared_form().map(|f| f.jumps) {
                                        rows.retain(|r| r.key != key);
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            let password = row.password_open.then(|| {
                let hint = if has_saved {
                    "A password is saved in the vault. Type a new one to replace it when you save."
                } else if crate::policy::current().disable_saved_passwords {
                    PASSWORD_ASKED
                } else {
                    "Saved in the vault, encrypted, when you save. Leave empty to be asked when you connect."
                };
                div()
                    .pl(px(22.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(saved_password_input(&row.password, p)))
                            .when(has_saved, |el| {
                                el.child(
                                    button((prefix, 102 + key * 4), "Forget saved password", ButtonKind::Ghost, p).on_click(cx.listener_in(
                                        move |this, _: &ClickEvent, window, cx| {
                                            let mut field = None;
                                            this.update_jump_row(key, |row| {
                                                row.remove_saved = true;
                                                field = Some(row.password.clone());
                                            });
                                            if let Some(field) = field {
                                                field.update(cx, |f, cx| f.set_value("", window, cx));
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .child(hint_text(hint.into(), p))
            });
            div().flex().flex_col().gap(px(6.)).child(fields).children(password)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(any, |el| el.child(header).children(rows))
            .child(
                div().flex().child(
                    icon_text_button((prefix, 99usize), "plus", "Add jump host", ButtonKind::Ghost, p)
                        .px(px(10.))
                        .on_click(cx.listener_in(|this, _: &ClickEvent, window, cx| this.add_jump_row(window, cx))),
                ),
            )
            .into_any_element()
    }
}
