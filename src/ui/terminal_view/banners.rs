//! What is drawn over the output: the command rail, the connect route, prompt cards, the
//! clipboard question and the disconnected banner.

use super::*;
use crate::session::ssh::{ConnectLog, LogKind, note_line};
use crate::ui::widgets::{dialog_card, dialog_mono, dialog_text};
use gpui::svg;
use gpui_component::tooltip::Tooltip;

impl TerminalView {
    /// Scroll so the entered line sits near the top of the view, and light it up briefly.
    fn jump_to_mark(&mut self, id: u64, cx: &mut Context<Self>) {
        {
            let mut term = self.term.lock();
            if term.mode().contains(TermMode::ALT_SCREEN) {
                return;
            }
            let Some(line) = self.marks.rows(&term).into_iter().find_map(|(m, line)| (m == id).then_some(line)) else {
                return;
            };
            let history = term.grid().history_size() as i32;
            let target = (2 - line.0).clamp(0, history);
            let current = term.grid().display_offset() as i32;
            term.scroll_display(Scroll::Delta(target - current));
        }
        let epoch = self.flash.map_or(0, |(_, e)| e) + 1;
        self.flash = Some((id, epoch));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH).await;
            let _ = this.update(cx, |this, cx| {
                if this.flash.is_some_and(|(_, e)| e == epoch) {
                    this.flash = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The command rail: one short line per entered command along the left edge, inside the
    /// terminal's padding so it takes no columns, with arrows to the top and back to the bottom.
    /// The commands whose lines are in view are bright, the rest dim. Hidden until there is
    /// output to scroll back through. Returns the view row to light up, if any.
    pub(super) fn render_rail(&mut self, cx: &mut Context<Self>) -> (Option<gpui::AnyElement>, Option<i32>) {
        if !self.command_rail || self.marks.list().is_empty() {
            return (None, None);
        }
        let (rows, offset, screen_rows, history) = {
            let term = self.term.lock();
            if term.mode().contains(TermMode::ALT_SCREEN) {
                return (None, None);
            }
            let grid = term.grid();
            if grid.history_size() == 0 {
                self.hovered_mark = None;
                return (None, None);
            }
            let (offset, screen, history) = (grid.display_offset(), grid.screen_lines(), grid.history_size());
            (self.marks.rows(&term), offset as i32, screen as i32, history as i32)
        };
        if rows.is_empty() {
            return (None, None);
        }
        let flash_row = self
            .flash
            .and_then(|(id, _)| rows.iter().find(|(m, _)| *m == id))
            .map(|(_, line)| line.0 + offset)
            .filter(|row| (0..screen_rows).contains(row));

        // The command being read: the newest one at the bottom, otherwise the last one that
        // starts in the top part of the view.
        let top = -offset;
        let current = if offset == 0 {
            rows.len() - 1
        } else {
            rows.iter().rposition(|(_, line)| line.0 <= top + (screen_rows / 4).max(2)).unwrap_or(0)
        };
        // Show as many as fit, keeping the current one in the window.
        let (_, cell_h) = self.cell.get();
        let fit = (((screen_rows as f32 * cell_h) * 0.85 / RAIL_STEP) as usize).max(3);
        let start = if rows.len() <= fit { 0 } else { current.saturating_sub(fit / 2).min(rows.len() - fit) };
        let end = (start + fit).min(rows.len());

        let appearance = cx.global::<Appearance>();
        let p = appearance.app;
        let mono = appearance.font_family.clone();
        let fg = rgb_to_hsla(appearance.term.foreground);
        let with_alpha = |a: f32| Hsla { a, ..fg };
        let hovered = self.hovered_mark;

        // A command is in view while any line from it to the next command is.
        let bottom = top + screen_rows - 1;
        let in_view = |i: usize| rows[i].1.0 <= bottom && rows.get(i + 1).is_none_or(|(_, next)| next.0 > top);

        // Always there, so the ticks never move; at that end already, faint and doing nothing.
        // Up to the top of what is shown: never into output a clear hid, which it offers to
        // restore there, as scrolling up does.
        let to_top = self.rail_end("rail-to-top", "Scroll to top", "chevron-up", offset < history, fg, cx, |this| {
            this.scroll_view(Scroll::Top)
        });
        let to_bottom = self.rail_end("rail-to-bottom", "Scroll to bottom", "chevron-down", offset != 0, fg, cx, |this| {
            this.scroll_to_bottom()
        });
        let ticks = rows[start..end].iter().enumerate().map(|(i, (id, _))| {
            let id = *id;
            let is_in_view = in_view(start + i);
            let is_hovered = hovered == Some(id);
            let card = is_hovered.then(|| self.marks.get(id)).flatten().map(|mark| {
                let (prompt, command) = mark.parts();
                let meta = if prompt.is_empty() {
                    mark.at.format("%H:%M").to_string()
                } else {
                    format!("{prompt} · {}", mark.at.format("%H:%M"))
                };
                div()
                    .absolute()
                    .left(px(PADDING_X + 4.))
                    .top(px(RAIL_STEP / 2. - 26.))
                    .min_w(px(200.))
                    .max_w(px(520.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(p.corner(12.))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(13.))
                            .text_color(p.text)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(command.to_string()),
                    )
                    .child(
                        div()
                            .font_family(p.font_family)
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(meta),
                    )
            });
            div()
                .id(SharedString::from(format!("mark-{id}")))
                .relative()
                .w(px(PADDING_X))
                .h(px(RAIL_STEP))
                .flex()
                .items_center()
                .cursor_pointer()
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over {
                        this.hovered_mark = Some(id);
                    } else if this.hovered_mark == Some(id) {
                        this.hovered_mark = None;
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus, cx);
                        this.jump_to_mark(id, cx);
                    }),
                )
                .child(
                    div()
                        .ml(px(2.))
                        .h(px(2.))
                        .rounded(px(1.))
                        .w(px(if is_hovered { 9. } else { 7. }))
                        .bg(with_alpha(if is_hovered {
                            1.0
                        } else if is_in_view {
                            0.9
                        } else {
                            0.3
                        })),
                )
                .children(card)
        });
        let rail = div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(PADDING_X))
            .flex()
            .flex_col()
            .justify_center()
            .child(to_top.mb(px(4.)))
            .children(ticks)
            .child(to_bottom.mt(px(4.)))
            .into_any_element();
        (Some(rail), flash_row)
    }

    /// An arrow at one end of the command rail, named `label`, drawn in `fg` and running `go`
    /// when `enabled`.
    #[allow(clippy::too_many_arguments)]
    fn rail_end(
        &self, id: &'static str, label: &'static str, icon: &str, enabled: bool, fg: Hsla, cx: &mut Context<Self>,
        go: impl Fn(&mut Self) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let with_alpha = move |a: f32| Hsla { a, ..fg };
        div()
            .id(id)
            .group(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .w(px(PADDING_X))
            .h(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .when(enabled, |el| el.cursor_pointer().tooltip(move |window, cx| Tooltip::new(label).build(window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if !enabled {
                        return;
                    }
                    window.focus(&this.focus, cx);
                    go(this);
                    cx.notify();
                }),
            )
            .child(
                svg()
                    .path(crate::ui::widgets::lucide_icon_path(icon))
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(with_alpha(if enabled { 0.55 } else { 0.15 }))
                    .when(enabled, |el| el.group_hover(id, move |s| s.text_color(with_alpha(1.0)))),
            )
    }

    /// Whether a question is open: a connection's user name, password or host key, or a paste
    /// to confirm. The workspace shows it as a modal over the whole window (see `prompt_modal`).
    pub fn has_prompt(&self) -> bool {
        self.prompt.is_some()
    }

    /// The open question as a card, for the workspace's modal layer. It lives there rather than
    /// in the terminal so the rest of the window (sidebar, other dialogs) is blocked while it is
    /// open.
    pub fn prompt_modal(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.prompt_card(cx)
    }

    /// Escape on the open question: what its Cancel (or Close) button does.
    pub fn cancel_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prompt {
            Some(ActivePrompt::Input { .. }) => self.answer_input(false, window, cx),
            Some(
                ActivePrompt::HostKey { .. }
                | ActivePrompt::HostKeyChanged { .. }
                | ActivePrompt::Outdated { .. }
                | ActivePrompt::Certificate { .. },
            ) => self.answer_host_key(false, window, cx),
            Some(_) => self.dismiss(window, cx),
            None => {}
        }
    }

    /// While connecting through Jump Hosts: the route page, with the current hop's question.
    pub(super) fn render_route(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let route = self.route.as_ref()?;
        let p = cx.global::<Appearance>().app;
        let hop = route.current();
        // The same pair, named and drawn the same, as the notice when a direct connection fails.
        let actions = vec![
            button("route-edit", "Edit host", ButtonKind::Ghost, p)
                .border_1()
                .border_color(p.border.blend(p.text.opacity(0.18)))
                .text_color(p.text)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(TerminalEvent::EditHost { hop })))
                .into_any_element(),
            button("route-retry", "Reconnect", ButtonKind::Primary, p)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::Reconnect)))
                .into_any_element(),
        ];
        Some(route.render(actions, p))
    }

    /// The open question as a card.
    fn prompt_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let p = cx.global::<Appearance>().app;
        let prompt = self.prompt.as_ref()?;
        let hop_name = self.route.as_ref().and_then(|r| r.hop_name(r.current()).map(str::to_string));
        let card = |title: &str, body: gpui::AnyElement, actions: Vec<gpui::AnyElement>| {
            dialog_card(title.to_string(), body, actions, p).into_any_element()
        };
        let text = |s: String| dialog_text(s, p);
        let mono = |s: String| dialog_mono(s, p);
        let element = match prompt {
            ActivePrompt::HostKey { fingerprint, algorithm, other_types, expected_cert, .. } => card(
                &match &hop_name {
                    Some(name) => format!("Trust {name}?"),
                    None => "Trust this server?".to_string(),
                },
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(if *expected_cert {
                        format!(
                            "A certificate authority is trusted for this host, yet the server presented an unsigned {algorithm} key instead of a certificate. That can happen on a server without a certificate, but it can also mean someone is intercepting the connection. Check this fingerprint with the server before trusting it."
                        )
                    } else if other_types.is_empty() {
                        format!("First connection to this host. Check that this {algorithm} key fingerprint matches the server before trusting it.")
                    } else {
                        format!(
                            "This PC already trusts a {} key for this host, but the server presented a {algorithm} key. That can happen when a server has keys of several types, but it can also mean someone is intercepting the connection. Check this fingerprint with the server before trusting it.",
                            other_types.join(" or ")
                        )
                    }))
                    .child(mono(fingerprint.clone()))
                    .into_any_element(),
                vec![
                    button("hk-cancel", "Don't connect", ButtonKind::Ghost, p)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(false, window, cx)))
                        .into_any_element(),
                    button("hk-trust", "Trust and connect", ButtonKind::Primary, p)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(true, window, cx)))
                        .into_any_element(),
                ],
            ),
            ActivePrompt::HostKeyChanged { fingerprint, previous, algorithm, openssh, .. } => card(
                &match &hop_name {
                    Some(name) => format!("Host key of {name} changed"),
                    None => "Host key changed".to_string(),
                },
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(format!(
                        "The server presented a different {algorithm} key than the one you trusted{}. Someone may be intercepting the connection, or the server was reinstalled. Only replace the key if you know why it changed, or after checking the new fingerprint with the server's administrator.",
                        if *openssh { " in your OpenSSH known_hosts" } else { "" }
                    )))
                    .when_some(previous.clone(), |el, previous| {
                        el.child(text("Trusted key:".into())).child(mono(previous))
                    })
                    .child(text("Key presented now:".into()))
                    .child(mono(fingerprint.clone()))
                    .when(*openssh, |el| {
                        el.child(text("Replacing trusts the new key in Komando only; your OpenSSH known_hosts is left as it is.".into()))
                    })
                    .into_any_element(),
                vec![
                    button("hkc-cancel", "Don't connect", ButtonKind::Ghost, p)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(false, window, cx)))
                        .into_any_element(),
                    button("hkc-replace", "Replace key and connect", ButtonKind::Danger, p)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(true, window, cx)))
                        .into_any_element(),
                ],
            ),
            ActivePrompt::Outdated { algorithms, .. } => card(
                &match &hop_name {
                    Some(name) => format!("{name} only supports outdated encryption"),
                    None => "This server only supports outdated encryption".to_string(),
                },
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(
                        "Someone on the network could break it and read or change what is sent, passwords included. This is common on old switches and controllers. Update the server's software if you can, and connect only over a network you trust. Komando remembers your choice for this server.".into(),
                    ))
                    .child(text("The best it offers:".into()))
                    .child(mono(algorithms.join(", ")))
                    .into_any_element(),
                vec![
                    button("od-cancel", "Don't connect", ButtonKind::Ghost, p)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(false, window, cx)))
                        .into_any_element(),
                    button("od-connect", "Connect anyway", ButtonKind::Danger, p)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(true, window, cx)))
                        .into_any_element(),
                ],
            ),
            ActivePrompt::Certificate { fingerprint, previous, .. } => {
                let changed = previous.is_some();
                card(
                    if changed { "The server's certificate changed" } else { "Trust the server's certificate?" },
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(text(if changed {
                            "The server presented a different certificate than the one you trusted, and no certificate authority vouches for this one. Servers renew their certificates now and then, but this can also mean someone is intercepting the connection. Check with the server's administrator before trusting the new one.".into()
                        } else {
                            "No certificate authority vouches for this server's certificate, as is usual for one the server made itself. Check that its fingerprint matches the server's before trusting it. Nothing, not even the user name, has been sent yet.".into()
                        }))
                        .when_some(previous.clone(), |el, previous| {
                            el.child(text("Trusted until now:".into())).child(mono(previous)).child(text("Presented now:".into()))
                        })
                        .child(mono(fingerprint.clone()))
                        .into_any_element(),
                    vec![
                        button("cert-cancel", "Don't connect", ButtonKind::Ghost, p)
                            .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(false, window, cx)))
                            .into_any_element(),
                        button(
                            "cert-trust",
                            if changed { "Trust the new certificate" } else { "Trust and connect" },
                            if changed { ButtonKind::Danger } else { ButtonKind::Primary },
                            p,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.answer_host_key(true, window, cx)))
                        .into_any_element(),
                    ],
                )
            }
            ActivePrompt::Input { label, secret, error, input, remember, .. } => card(
                label,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(if *secret { password_input(input, p).into_any_element() } else { Input::new(input).into_any_element() })
                    .when_some(*remember, |el, ticked| {
                        let view = cx.entity().downgrade();
                        el.child(crate::ui::widgets::labeled_checkbox("in-remember", "Remember for this host", ticked, p, move |clicked, window, cx| {
                            let _ = view.update(cx, |this, cx| this.toggle_remember(clicked, window, cx));
                        }))
                    })
                    .into_any_element(),
                // A wrong password shows beside the buttons, so they don't move.
                crate::ui::widgets::actions_with_error(
                    error.clone(),
                    vec![
                        button("in-cancel", "Cancel", ButtonKind::Ghost, p)
                            .on_click(cx.listener(|this, _, window, cx| this.answer_input(false, window, cx)))
                            .into_any_element(),
                        button("in-ok", "Continue", ButtonKind::Primary, p)
                            .on_click(cx.listener(|this, _, window, cx| this.answer_input(true, window, cx)))
                            .into_any_element(),
                    ],
                    p,
                ),
            ),
            ActivePrompt::ConfirmPaste { lines, .. } => {
                let (title, body) = if *lines > 1 {
                    (format!("Paste {lines} lines?"), "Each line may run as a separate command on this machine.")
                } else {
                    ("Paste text ending with a line break?".into(), "The trailing line break may run this command immediately on this machine.")
                };
                card(
                    &title,
                    text(body.into()),
                    vec![
                        button("pp-cancel", "Cancel", ButtonKind::Ghost, p)
                            .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)))
                            .into_any_element(),
                        button("pp-ok", "Paste", ButtonKind::Primary, p)
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_paste(window, cx)))
                            .into_any_element(),
                    ],
                )
            }
        };
        Some(element)
    }

    /// A program asked to put `text` on the clipboard (OSC 52).
    pub(super) fn clipboard_store(&mut self, text: String, cx: &mut Context<Self>) {
        use crate::model::RemoteClipboard;
        match self.clipboard {
            RemoteClipboard::Allow => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            RemoteClipboard::Never => log::info!("a program on the host asked to copy to the clipboard: not allowed"),
            // The question stays about the text it shows until it is answered: a later copy
            // replacing it could be what a click meant for the first one copied.
            RemoteClipboard::Ask if self.clipboard_ask.is_some() => {
                log::info!("a program on the host asked to copy to the clipboard again while asked: dropped")
            }
            RemoteClipboard::Ask => {
                self.clipboard_ask = Some(text);
                cx.notify();
            }
        }
    }

    /// The Host's clipboard choice or Settings changed. A copy still waiting is dropped
    /// unless it's still to be asked about.
    pub fn set_clipboard(&mut self, policy: crate::model::RemoteClipboard, cx: &mut Context<Self>) {
        if self.clipboard != policy {
            self.clipboard = policy;
            if policy != crate::model::RemoteClipboard::Ask {
                self.clipboard_ask = None;
            }
            cx.notify();
        }
    }

    /// An answer to the clipboard question: copy it or not, and for "Always" and "Never" keep
    /// the choice for the Host (`remember`).
    fn answer_clipboard(&mut self, copy: bool, remember: bool, cx: &mut Context<Self>) {
        let Some(text) = self.clipboard_ask.take() else { return };
        if copy {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if remember {
            cx.emit(TerminalEvent::ClipboardChoice { allow: copy });
        }
        cx.notify();
    }

    /// What floats at the top of the output, stacked so one never covers another: the
    /// connection banner, then the Restore scrollback button.
    pub(super) fn render_top_notices(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let banner = self.render_connection_banner(cx);
        // The route page covers the output, so there is nothing to restore in view under it.
        let restore = if self.route.is_none() { self.render_restore(cx) } else { None };
        if banner.is_none() && restore.is_none() {
            return None;
        }
        Some(
            div()
                .absolute()
                .top(px(8.))
                .left(px(16.))
                .right(px(16.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .children(banner)
                .children(restore)
                .into_any_element(),
        )
    }

    pub(super) fn render_clipboard_ask(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let text = self.clipboard_ask.as_ref()?;
        let p = cx.global::<Appearance>().app;
        let (summary, preview) = clipboard_preview(text);
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .left(px(16.))
                .right(px(16.))
                .flex()
                .justify_center()
                .child(
                    floating_card(
                        "clipboard-ask",
                        gpui::Role::AlertDialog,
                        "A program wants to copy to your clipboard",
                        p,
                    )
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .px(px(14.))
                        .py(px(10.))
                        .child(div().text_color(p.text).child(format!("A program on this host wants to copy {summary} to your clipboard.")))
                        .child(
                            div()
                                .min_w_0()
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(p.corner(6.))
                                .bg(p.muted)
                                .font_family(p.mono_family)
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(preview),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    button("clipboard-never", "Never for this host", ButtonKind::Ghost, p)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_clipboard(false, true, cx))),
                                )
                                .child(
                                    button("clipboard-deny", "Not now", ButtonKind::Ghost, p)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_clipboard(false, false, cx))),
                                )
                                .child(
                                    button("clipboard-always", "Always for this host", ButtonKind::Secondary, p)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_clipboard(true, true, cx))),
                                )
                                .child(
                                    button("clipboard-once", "Allow once", ButtonKind::Primary, p)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_clipboard(true, false, cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The Session just disconnected. An SSH connection says so in its log, with how to
    /// reconnect; when the terminal closed it (Disconnect), or for any other (a local shell that
    /// exited), say it here, below the output.
    pub(super) fn tell_end(&self) {
        let Status::Disconnected(reason) = &self.status else { return };
        if self.tells_end || self.route.is_some() {
            return;
        }
        let failed = !self.was_connected && !self.status.ended_by_user();
        let (kind, enter) = if failed { (LogKind::Fail, "Press Enter to retry") } else { (LogKind::Step, "Press Enter to reconnect") };
        let reason = reason.trim();
        // A connection that keeps a log (SSH, Telnet, Serial, FTP) says it there, tagged alike.
        if ConnectLog::closed_by_terminal(self.term.clone(), self.proxy.clone(), kind, reason, enter) {
            return;
        }
        let mut term = self.term.lock();
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        // A program that was running can't undo what it switched on any more.
        if term.mode().contains(TermMode::ALT_SCREEN) {
            parser.advance(&mut *term, b"\x1b[?1049l");
        }
        parser.advance(&mut *term, b"\x1b[0m\x1b[?25h");
        if term.grid().cursor.point.column.0 > 0 {
            parser.advance(&mut *term, b"\r\n");
        }
        let said = if reason.is_empty() { "Disconnected".to_string() } else { format!("Disconnected: {reason}") };
        parser.advance(&mut *term, note_line(None, kind, &said).as_bytes());
        parser.advance(&mut *term, note_line(None, LogKind::Step, enter).as_bytes());
    }
}

/// A card floating over the output, at most 560 wide: what the terminal tells or asks without
/// taking the keyboard. Clicks on it don't reach the terminal.
pub(super) fn floating_card(
    id: &'static str, role: gpui::Role, label: impl Into<SharedString>, p: crate::theme::AppPalette,
) -> gpui::Stateful<gpui::Div> {
    let stop = |_: &MouseDownEvent, window: &mut Window, cx: &mut gpui::App| {
        // Not a click on the terminal: no selection, and the keyboard stays where it was.
        window.prevent_default();
        cx.stop_propagation();
    };
    div()
        .id(id)
        .role(role)
        .aria_label(label.into())
        .min_w_0()
        .max_w(px(560.))
        .rounded(p.corner(10.))
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .font_family(p.font_family)
        .text_size(px(13.))
        .cursor_default()
        .on_mouse_down(MouseButton::Left, stop)
        .on_mouse_down(MouseButton::Middle, stop)
        .on_mouse_down(MouseButton::Right, stop)
}
