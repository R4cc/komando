//! When the connection goes quiet or is lost: the banner that says how long the server has not
//! replied, and connecting again by itself after a drop, with the countdown to the next try
//! (docs/adr/0025-reconnecting-on-its-own.md).

use super::*;
use crate::ui::widgets::button_enabled;

/// The wait before the first automatic attempt after a drop. Each failed attempt doubles it.
const FIRST_DELAY: Duration = Duration::from_secs(1);
/// The longest wait between two attempts.
const MAX_DELAY: Duration = Duration::from_secs(30);
/// How long after the drop Komando keeps trying. A link that hasn't come back by then is down
/// for longer than a blip, and the user is better off choosing when to try again.
const GIVE_UP_AFTER: Duration = Duration::from_secs(10 * 60);

/// Trying to connect again after the connection was lost.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Reconnecting {
    /// When the connection was lost: trying stops [`GIVE_UP_AFTER`] later.
    since: Instant,
    /// Attempts started so far.
    tries: u32,
    /// When the next attempt starts; `None` while one is on its way.
    next: Option<Instant>,
}

impl Reconnecting {
    pub(super) fn new(now: Instant) -> Self {
        Self { since: now, tries: 0, next: None }
    }

    /// The connection was lost, or an attempt failed the same way: when the next attempt
    /// starts, or `None` when it is time to give up.
    pub(super) fn schedule(&mut self, now: Instant) -> Option<Instant> {
        if now.saturating_duration_since(self.since) >= GIVE_UP_AFTER {
            self.next = None;
            return None;
        }
        let at = now + delay(self.tries);
        self.next = Some(at);
        Some(at)
    }

    /// An attempt started, by itself or because the user asked for it now.
    pub(super) fn started(&mut self) {
        self.tries += 1;
        self.next = None;
    }

    /// When the next attempt starts, while waiting for it.
    pub(super) fn next(&self) -> Option<Instant> {
        self.next
    }
}

/// The wait before attempt number `tries` (counted from 0): 1, 2, 4, 8, 16 s, then 30 s.
fn delay(tries: u32) -> Duration {
    FIRST_DELAY.saturating_mul(1 << tries.min(5)).min(MAX_DELAY)
}

/// Whole seconds left until `at`, rounded up so the count never shows 0 before it is time.
fn seconds_until(at: Instant, now: Instant) -> u64 {
    let left = at.saturating_duration_since(now);
    left.as_secs() + u64::from(left.subsec_nanos() > 0)
}

impl TerminalView {
    /// Whether this terminal is trying to connect again by itself.
    pub fn is_reconnecting(&self) -> bool {
        self.reconnecting.is_some()
    }

    /// Switch connecting again by itself on or off (Settings → General). Off stops a retry
    /// already counting down.
    pub fn set_auto_reconnect(&mut self, on: bool, cx: &mut Context<Self>) {
        self.auto_reconnect = on;
        if !on {
            self.stop_reconnecting(cx);
        }
    }

    /// Give up connecting again by itself: the user stopped it, closed the Session, or the
    /// attempt needs them (a password, a Host Key, the Vault). Enter still reconnects.
    pub fn stop_reconnecting(&mut self, cx: &mut Context<Self>) {
        if self.reconnecting.take().is_some() {
            self.reconnect_timer = None;
            cx.notify();
        }
    }

    /// A connection attempt starts in this terminal: one that was counted down to is on its way.
    pub(super) fn reconnect_started(&mut self) {
        if let Some(reconnecting) = self.reconnecting.as_mut() {
            reconnecting.started();
        }
        self.reconnect_timer = None;
    }

    /// The Session just disconnected; `lost`: because the network or the server went away (see
    /// `session::Lost`). A shell that was open, or an automatic attempt that failed the same way,
    /// is tried again after a while; anything else ends the trying.
    pub(super) fn after_disconnect(&mut self, lost: bool, cx: &mut Context<Self>) {
        let dropped_or_retried = self.was_connected || self.reconnecting.is_some();
        if !lost || !self.auto_reconnect || !dropped_or_retried {
            self.stop_reconnecting(cx);
            return;
        }
        let now = Instant::now();
        let reconnecting = self.reconnecting.get_or_insert_with(|| Reconnecting::new(now));
        match reconnecting.schedule(now) {
            Some(_) => self.count_down(cx),
            None => self.stop_reconnecting(cx),
        }
    }

    /// Redraw the countdown each second, and ask for the next attempt when it is time.
    fn count_down(&mut self, cx: &mut Context<Self>) {
        self.reconnect_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                let wait = this
                    .update(cx, |this, _| {
                        let next = this.reconnecting.as_ref()?.next()?;
                        let left = next.saturating_duration_since(Instant::now());
                        // To the next whole second left, so the count changes as a clock's does.
                        let part = Duration::from_nanos(u64::from(left.subsec_nanos()));
                        Some(if part.is_zero() { left.min(Duration::from_secs(1)) } else { part })
                    })
                    .ok()
                    .flatten();
                let Some(wait) = wait else { return };
                cx.background_executor().timer(wait).await;
                let due = this.update(cx, |this, cx| {
                    let next = this.reconnecting.as_ref().and_then(Reconnecting::next);
                    cx.notify();
                    next.is_some_and(|next| next <= Instant::now())
                });
                match due {
                    Ok(true) => {
                        let _ = this.update(cx, |_, cx| cx.emit(TerminalEvent::Retry));
                        return;
                    }
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
        }));
        cx.notify();
    }

    /// While connected: the Host hasn't answered a latency ping for 5 s or more. The banner
    /// counts the seconds up until a reply comes.
    pub(super) fn server_silent_for(&self, now: Instant) -> Option<Duration> {
        if self.status != Status::Connected {
            return None;
        }
        self.latency.last()?.silent_for(now)
    }

    /// New latency for a hop arrived: keep the silence banner's count going while the server
    /// says nothing.
    pub(super) fn watch_silence(&mut self, cx: &mut Context<Self>) {
        if self.silence_timer.is_some() || self.server_silent_for(Instant::now()).is_none() {
            return;
        }
        self.silence_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                // Wake when the count of whole seconds changes, not more often.
                let wait = this
                    .update(cx, |this, _| this.server_silent_for(Instant::now()))
                    .ok()
                    .flatten()
                    .map_or(Duration::from_secs(1), |silent| {
                        Duration::from_secs(1) - Duration::from_nanos(silent.subsec_nanos().into())
                    });
                cx.background_executor().timer(wait).await;
                let silent = this.update(cx, |this, cx| {
                    cx.notify();
                    this.server_silent_for(Instant::now()).is_some()
                });
                if !matches!(silent, Ok(true)) {
                    let _ = this.update(cx, |this, _| this.silence_timer = None);
                    return;
                }
            }
        }));
    }

    /// The banner at the top of the pane: how long the server has been silent, or the countdown
    /// to connecting again with a way to do it now or stop. Its size stays put while it counts:
    /// seconds take two tabular digits, and while losing the connection the text keeps the room
    /// of the longest countdown, so the buttons beside it never move.
    pub(super) fn render_connection_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let now = Instant::now();
        let p = cx.global::<Appearance>().app;
        let (text, widest, actions): (String, Option<String>, Vec<gpui::AnyElement>) = match &self.reconnecting {
            Some(reconnecting) => {
                let waiting = reconnecting.next().is_some();
                let text = match reconnecting.next() {
                    Some(at) => format!("Connection lost. Reconnecting in {}", seconds(seconds_until(at, now))),
                    None => "Connection lost. Reconnecting…".to_string(),
                };
                let widest = format!("Connection lost. Reconnecting in {}", seconds(MAX_DELAY.as_secs()));
                let actions = vec![
                    // Shown while an attempt runs too, unavailable, so the banner keeps its shape.
                    button_enabled("reconnect-now", "Reconnect now", ButtonKind::Secondary, waiting, p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.reconnecting.as_ref().is_some_and(|r| r.next().is_some()) {
                                cx.emit(TerminalEvent::Reconnect);
                            }
                        }))
                        .into_any_element(),
                    button("reconnect-stop", "Stop", ButtonKind::Ghost, p)
                        .on_click(cx.listener(|this, _, _, cx| this.stop_reconnecting(cx)))
                        .into_any_element(),
                ];
                (text, Some(widest), actions)
            }
            None => {
                let silent = self.server_silent_for(now)?;
                (format!("No reply from the server for {}", seconds(silent.as_secs())), None, vec![])
            }
        };
        let label = text.clone();
        let text = crate::ui::widgets::tabular(div()).text_color(p.text).child(text);
        let text = match widest {
            // The widest text, unseen, holds the room; the one shown sits over it.
            Some(widest) => div()
                .relative()
                .child(crate::ui::widgets::tabular(div()).text_color(gpui::transparent_black()).child(widest))
                .child(text.absolute().top_0().left_0())
                .into_any_element(),
            None => text.into_any_element(),
        };
        Some(
            super::banners::floating_card("connection-banner", gpui::Role::Status, label, p)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .pl(px(14.))
                .pr(px(if actions.is_empty() { 14. } else { 6. }))
                .py(px(6.))
                .child(text)
                .when(!actions.is_empty(), |el| el.child(div().flex().gap(px(4.)).children(actions)))
                .into_any_element(),
        )
    }
}

/// A count of seconds padded to two figures with a figure space, as wide as any other count.
fn seconds(count: u64) -> String {
    format!("{count:\u{2007}>2} s")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_up_to_half_a_minute() {
        let waits: Vec<u64> = (0..8).map(|tries| delay(tries).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(delay(u32::MAX), MAX_DELAY);
    }

    #[test]
    fn each_attempt_waits_longer_until_ten_minutes_have_passed() {
        let lost = Instant::now();
        let mut reconnecting = Reconnecting::new(lost);
        assert_eq!(reconnecting.next(), None);
        assert_eq!(reconnecting.schedule(lost), Some(lost + Duration::from_secs(1)));
        assert_eq!(reconnecting.next(), Some(lost + Duration::from_secs(1)));
        reconnecting.started();
        assert_eq!(reconnecting.next(), None, "nothing to count down while an attempt is on its way");
        let failed = lost + Duration::from_secs(3);
        assert_eq!(reconnecting.schedule(failed), Some(failed + Duration::from_secs(2)));
        reconnecting.started();
        assert_eq!(reconnecting.schedule(failed), Some(failed + Duration::from_secs(4)));

        // Attempts that fail on and on: the trying ends ten minutes after the drop.
        let mut at = failed;
        let mut attempts = 3;
        while let Some(next) = reconnecting.schedule(at) {
            assert!(next.duration_since(at) <= MAX_DELAY);
            reconnecting.started();
            attempts += 1;
            // Each attempt takes a while to fail, as one that times out does.
            at = next + Duration::from_secs(15);
        }
        assert!(at.duration_since(lost) >= GIVE_UP_AFTER);
        assert!(at.duration_since(lost) < GIVE_UP_AFTER + MAX_DELAY + Duration::from_secs(15));
        assert!((12..30).contains(&attempts), "{attempts} attempts");
        assert_eq!(reconnecting.next(), None);
    }

    #[test]
    fn the_countdown_never_shows_zero_before_it_is_time() {
        let now = Instant::now();
        assert_eq!(seconds_until(now + Duration::from_millis(4200), now), 5);
        assert_eq!(seconds_until(now + Duration::from_secs(4), now), 4);
        assert_eq!(seconds_until(now + Duration::from_millis(1), now), 1);
        assert_eq!(seconds_until(now, now), 0);
        assert_eq!(seconds_until(now, now + Duration::from_secs(1)), 0);
    }
}
