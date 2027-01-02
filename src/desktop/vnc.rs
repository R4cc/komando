//! VNC through vnc-rs: no authentication or classic VNC password authentication, ZRLE,
//! CopyRect and Raw pictures.
//!
//! Classic VNC encrypts nothing after the password exchange, so a Host's VNC desktop is best
//! reached through its SSH Session (`Desktop::through_ssh`); the form says so.
//!
//! The clipboard is VNC's cut text: plain text both ways, with LF line breaks. The protocol
//! defines it as Latin-1; vnc-rs sends and reads UTF-8, which servers that follow the letter
//! show as other characters past ASCII.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use vnc::{ClientKeyEvent, ClientMouseEvent, PixelFormat, VncClient, VncConnector, VncEncoding, VncError, VncEvent, X11Event};
use zeroize::Zeroizing;

use super::keys::{self, Key};
use super::{Attempt, Button, DesktopEvent, HANDSHAKE_TIMEOUT, Input, Link, Picture, Quality, Target, handshake_timed_out, sign_in};
use crate::session::CLOSED_BY_USER;
use crate::session::ssh::ConnectClock;

/// How often Komando asks for what changed on screen once an update arrives (30 fps cap).
const REFRESH: Duration = Duration::from_millis(33);
/// Gentle fallback refresh while the screen is idle: RFB servers hold one incremental request
/// until pixels change, so polling 30 times/sec while idle only wastes outbound packets.
const IDLE_REFRESH: Duration = Duration::from_secs(5);
/// Maximum queued UI input events drained and coalesced per batch.
const INPUT_BATCH_MAX: usize = 64;
/// How long keys released as the desktop closes have to go out: vnc-rs hands them to a task of
/// its own, which closing stops.
const RELEASE_FLUSH: Duration = Duration::from_millis(50);
/// Maximum queued VNC server events drained and applied under one `Picture` lock.
const EVENT_BATCH_MAX: usize = 64;

/// The most text sent to the clipboard at once. vnc-rs drops the connection on more coming
/// back, and servers may do the same.
const MAX_CLIPBOARD: usize = 1024 * 1024;

/// The password the server asked for, typed in: kept to remember it once signed in.
type Typed = Arc<Mutex<Option<(Zeroizing<String>, bool)>>>;

/// vnc-rs's words when the server offers only sign-ins it doesn't implement (Apple, VeNCrypt,
/// TLS…).
const UNSUPPORTED_SIGN_IN: &str = "Security type apart from Vnc Auth has not been implemented";

pub(super) async fn run(target: Target, link: &mut Link) -> Result<String> {
    let mut password = target.password.clone();
    let attempt = async |link: &Link, error: Option<String>| {
        let typed = Typed::default();
        let sent = Arc::new(AtomicBool::new(false));
        match connect(&target, link, password.take(), error, typed.clone(), sent.clone(), HANDSHAKE_TIMEOUT).await {
            Ok(client) => {
                let remember = typed.lock().expect("typed").take().filter(|(_, remember)| *remember);
                Ok(Attempt::Connected { connection: client, remember: remember.map(|(password, _)| (None, password)) })
            }
            Err(VncError::WrongPassword) => Ok(Attempt::Retry(Some("The password is incorrect.".to_string()))),
            Err(VncError::General(reason)) if reason == CANCELED => Ok(Attempt::Canceled),
            Err(VncError::General(reason)) if reason == TIMED_OUT => Err(handshake_timed_out()),
            // RFB 3.8 servers refuse a password with a reason of their own rather than as
            // "wrong password": once one was sent, ask again, with the server's words.
            Err(VncError::General(reason)) if sent.load(Ordering::Acquire) => {
                let reason = reason.trim();
                Ok(Attempt::Retry(Some(if reason.is_empty() {
                    "The password is incorrect.".to_string()
                } else {
                    format!("The password was refused: {reason}")
                })))
            }
            Err(VncError::General(reason)) if reason == UNSUPPORTED_SIGN_IN => {
                Err(anyhow!("{}", describe(&VncError::ConnectError)))
            }
            Err(err @ VncError::General(_)) => Err(anyhow!("{}", describe(&err))),
            Err(err) => Err(anyhow!("Connecting failed: {}", describe(&err))),
        }
    };
    let active = async |(client, format), link: &mut Link| active(client, link, format, target.clipboard).await;
    sign_in(link, attempt, active).await
}

const CANCELED: &str = "canceled";
const TIMED_OUT: &str = "timed out";

fn describe(err: &VncError) -> String {
    match err {
        VncError::InvalidSecurityTyep(_) | VncError::ConnectError => {
            "the server wants a kind of sign-in Komando doesn't support (only none and VNC password are).".into()
        }
        VncError::General(reason) => reason.clone(),
        other => other.to_string(),
    }
}

async fn connect(
    target: &Target,
    link: &Link,
    password: Option<Zeroizing<String>>,
    error: Option<String>,
    typed: Typed,
    sent: Arc<AtomicBool>,
    timeout: Duration,
) -> Result<(VncClient, PixelFormat), VncError> {
    let (stream, setup) = target.route.open().await.map_err(|err| VncError::General(format!("{err:#}")))?;
    // Kept for the whole connection: vnc-rs asks for it in the handshake only.
    let format = pixel_format(super::Route::quality(target, link, setup));
    // Paused while the sign-in prompt is open: the user may take longer than the timeout.
    let clock = ConnectClock::new();
    // Asked only if the server wants a password: a saved one first, else the user.
    let events = link.events.clone();
    let asking = clock.clone();
    let ask = async move {
        if let Some(password) = password {
            sent.store(true, Ordering::Release);
            return Ok(password.to_string());
        }
        let (reply, answer) = futures::channel::oneshot::channel();
        let prompt = super::DesktopPrompt::SignIn { user: None, needs_user: false, error, reply };
        asking.pause();
        let _ = events.unbounded_send(DesktopEvent::Prompt(prompt));
        let answer = answer.await.ok().flatten();
        asking.resume();
        match answer {
            Some(answer) => {
                let password = answer.password.to_string();
                *typed.lock().expect("typed") = Some((answer.password, answer.remember));
                sent.store(true, Ordering::Release);
                Ok(password)
            }
            None => Err(VncError::General(CANCELED.into())),
        }
    };
    let handshake = async {
        VncConnector::new(stream)
            .set_auth_method(ask)
            .add_encoding(VncEncoding::Zrle)
            .add_encoding(VncEncoding::CopyRect)
            .add_encoding(VncEncoding::Raw)
            .add_encoding(VncEncoding::DesktopSizePseudo)
            // Brings the layout replies (`VncEvent::DesktopUpdate`) a resize of the remote desktop needs.
            .add_encoding(VncEncoding::ExtendedDesktopSizePseudo)
            .allow_shared(target.shared)
            .set_pixel_format(format)
            .build()?
            .try_start()
            .await?
            .finish()
    };
    let client = clock.limit(timeout, handshake).await.unwrap_or_else(|| Err(VncError::General(TIMED_OUT.into())))?;
    Ok((client, format))
}

/// The pixels asked of the server: full color, or fewer bits per pixel to send less. Auto is
/// picked by the time this is asked (`Quality::on_link`).
fn pixel_format(quality: Quality) -> PixelFormat {
    let mut format = PixelFormat::bgra();
    match quality {
        Quality::High | Quality::Auto => {}
        // RGB565.
        Quality::Medium => {
            format.bits_per_pixel = 16;
            format.depth = 16;
            (format.red_max, format.green_max, format.blue_max) = (31, 63, 31);
            (format.red_shift, format.green_shift, format.blue_shift) = (11, 5, 0);
        }
        // BGR233.
        Quality::Low => {
            format.bits_per_pixel = 8;
            format.depth = 8;
            (format.red_max, format.green_max, format.blue_max) = (7, 7, 3);
            (format.red_shift, format.green_shift, format.blue_shift) = (0, 3, 6);
        }
    }
    format
}

/// Precomputed pixel-format converter from VNC's negotiated format into opaque BGRA.
/// Built once per connection so 8-bit and 16-bit updates convert with a single bounds-free
/// table lookup per pixel instead of per-channel shifts, masks and divisions.
enum Converter {
    Bgra32,
    Lut8(Box<[[u8; 4]; 256]>),
    Lut16(Box<[[u8; 4]; 65_536]>),
}

impl Converter {
    fn new(format: &PixelFormat) -> Self {
        let scale = |value: u32, max: u16| (value * 255 / u32::from(max.max(1))) as u8;
        match format.bits_per_pixel / 8 {
            4 => Self::Bgra32,
            2 => {
                let table = |max: u16| (0..=u32::from(max)).map(|v| scale(v, max)).collect::<Vec<u8>>();
                let (r_lut, g_lut, b_lut) = (table(format.red_max), table(format.green_max), table(format.blue_max));
                let (r_shift, g_shift, b_shift) = (format.red_shift, format.green_shift, format.blue_shift);
                let (r_mask, g_mask, b_mask) = (format.red_max, format.green_max, format.blue_max);
                // Built on the heap directly so a 256 KiB table never sits on the stack.
                let mut lut = Vec::with_capacity(65_536);
                for v in 0..=u16::MAX {
                    lut.push([
                        b_lut[((v >> b_shift) & b_mask) as usize],
                        g_lut[((v >> g_shift) & g_mask) as usize],
                        r_lut[((v >> r_shift) & r_mask) as usize],
                        0xff,
                    ]);
                }
                Self::Lut16(lut.into_boxed_slice().try_into().expect("65536 entries"))
            }
            _ => {
                let mut lut = Box::new([[0u8; 4]; 256]);
                for (i, entry) in lut.iter_mut().enumerate() {
                    let v = i as u32;
                    let ch = |shift: u8, max: u16| scale((v >> shift) & u32::from(max), max);
                    *entry = [
                        ch(format.blue_shift, format.blue_max),
                        ch(format.green_shift, format.green_max),
                        ch(format.red_shift, format.red_max),
                        0xff,
                    ];
                }
                Self::Lut8(lut)
            }
        }
    }

    /// Write `data` for `rect` straight into `picture` without an intermediate conversion buffer.
    fn put_into(&self, picture: &mut Picture, rect: &vnc::Rect, data: &[u8]) {
        let (x, y, w, h) = (rect.x.into(), rect.y.into(), rect.width.into(), rect.height.into());
        match self {
            Self::Bgra32 => picture.put(x, y, w, h, data, usize::from(rect.width) * 4),
            Self::Lut8(lut) => picture.put_lut8(x, y, w, h, data, usize::from(rect.width), lut),
            Self::Lut16(lut) => picture.put_lut16(x, y, w, h, data, usize::from(rect.width) * 2, lut),
        }
    }
}

/// Pixels in `format` (little endian, true color) as the picture's BGRA, written through a
/// single-row `Picture` so tests exercise the exact direct-LUT path.
#[cfg(test)]
fn to_bgra(data: &[u8], format: &PixelFormat) -> Vec<u8> {
    let bpp = usize::from(format.bits_per_pixel / 8).max(1);
    let count = (data.len() / bpp) as u32;
    let mut picture = Picture::default();
    picture.resize(count.max(1), 1).unwrap();
    let rect = vnc::Rect { x: 0, y: 0, width: count as u16, height: 1 };
    Converter::new(format).put_into(&mut picture, &rect, data);
    picture.bgra
}

/// Refresh ticks (~1/3 s) the view may leave a changed picture undrawn before the server is no
/// longer asked for each next one: the desktop is in a tab not shown, or the window is
/// minimized. The [`IDLE_REFRESH`] goes on, and drawing it again resumes at the next tick.
const UNDRAWN_TICKS: u32 = 10;

async fn active(client: VncClient, link: &mut Link, format: PixelFormat, mut sharing: bool) -> Result<String> {
    let mut refresh = tokio::time::interval(REFRESH);
    let mut pointer = Pointer::default();
    let converter = Converter::new(&format);
    // vnc-rs already asked for the initial whole screen at the end of the handshake. Ask for
    // the next incremental update after a frame arrives, or gently while idle.
    let mut pending_refresh = false;
    let mut undrawn_ticks: u32 = 0;
    let mut last_refresh = std::time::Instant::now();
    let reason = loop {
        tokio::select! {
            event = client.recv_event() => match event {
                Ok(first) => {
                    let mut events = Vec::with_capacity(8);
                    let mut stop = matches!(first, VncEvent::Error(_));
                    events.push(first);
                    if !stop {
                        while events.len() < EVENT_BATCH_MAX {
                            match client.poll_event().await {
                                Ok(Some(next)) => {
                                    stop = matches!(next, VncEvent::Error(_));
                                    events.push(next);
                                    if stop {
                                        break;
                                    }
                                }
                                Ok(None) => break,
                                Err(err) => {
                                    events.push(VncEvent::Error(err.to_string()));
                                    break;
                                }
                            }
                        }
                    }
                    // Check before `link.draw` marks `pending = true` for the new frame.
                    let was_drawn = !link.undrawn();
                    let (saw_frame, stop_reason) = show_batch(events, link, &converter, sharing)?;
                    if let Some(reason) = stop_reason {
                        break reason;
                    }
                    if saw_frame {
                        // When the view already drew the previous frame and the refresh interval
                        // has elapsed (after idle or on a WAN link slower than REFRESH), ask for
                        // the next update right away instead of waiting up to 33 ms for the tick.
                        if was_drawn && last_refresh.elapsed() >= REFRESH {
                            pending_refresh = false;
                            last_refresh = std::time::Instant::now();
                            if client.input(X11Event::Refresh).await.is_err() {
                                break "The connection ended.".into();
                            }
                        } else {
                            pending_refresh = true;
                        }
                    }
                }
                Err(err) => break format!("The connection ended: {err}"),
            },
            input = link.input.recv() => {
                let Some(first) = input else { break CLOSED_BY_USER.into() };
                let mut batch = Vec::with_capacity(8);
                let closed = matches!(first, Input::Close);
                batch.push(first);
                if !closed {
                    while batch.len() < INPUT_BATCH_MAX {
                        match link.input.try_recv() {
                            Ok(next) => {
                                let stop = matches!(next, Input::Close);
                                batch.push(next);
                                if stop {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
                coalesce_inputs(&mut batch);
                let mut stop_reason = None;
                for input in batch {
                    match input {
                        Input::Close => {
                            // Not every server lets go of a viewer's keys when it leaves: Ctrl
                            // and Shift of a shortcut that closed the pane would stay down for
                            // whoever uses the desktop next.
                            let held = pointer.events(Input::ReleaseAll);
                            if !held.is_empty() {
                                for event in held {
                                    let _ = client.input(event).await;
                                }
                                tokio::time::sleep(RELEASE_FLUSH).await;
                            }
                            stop_reason = Some(CLOSED_BY_USER.into());
                            break;
                        }
                        Input::ShareClipboard(on) => sharing = on,
                        Input::Clipboard(text) => {
                            let text = super::with_lf(&text);
                            if !sharing || text.len() > MAX_CLIPBOARD {
                                continue;
                            }
                            if let Err(err) = client.input(X11Event::CopyText(text)).await {
                                stop_reason = Some(format!("The connection ended: {err}"));
                                break;
                            }
                        }
                        input => {
                            for event in pointer.events(input) {
                                if let Err(err) = client.input(event).await {
                                    stop_reason = Some(format!("The connection ended: {err}"));
                                    break;
                                }
                            }
                            if stop_reason.is_some() {
                                break;
                            }
                        }
                    }
                }
                if let Some(reason) = stop_reason {
                    break reason;
                }
            }
            _ = refresh.tick() => {
                // A VNC server sends only what it is asked for, so nobody pays for frames of a
                // desktop that isn't on screen: not the server, the link, nor this PC.
                undrawn_ticks = if link.undrawn() { undrawn_ticks.saturating_add(1) } else { 0 };
                let shown = undrawn_ticks < UNDRAWN_TICKS;
                if (pending_refresh && shown) || last_refresh.elapsed() >= IDLE_REFRESH {
                    pending_refresh = false;
                    last_refresh = std::time::Instant::now();
                    if client.input(X11Event::Refresh).await.is_err() {
                        break "The connection ended.".into();
                    }
                }
            }
        }
    };
    let _ = client.close().await;
    Ok(reason)
}

/// Coalesce queued UI inputs before sending: consecutive pointer moves keep only the latest
/// coordinates, and consecutive clipboard offers keep only the latest text.
fn coalesce_inputs(events: &mut Vec<Input>) {
    let mut out: Vec<Input> = Vec::with_capacity(events.len());
    for event in events.drain(..) {
        match (out.last_mut(), event) {
            (Some(Input::Pointer { x, y }), Input::Pointer { x: nx, y: ny }) => {
                *x = nx;
                *y = ny;
            }
            (Some(Input::Clipboard(prev)), Input::Clipboard(next)) => {
                *prev = next;
            }
            (_, event) => out.push(event),
        }
    }
    *events = out;
}

/// Apply a batch of queued VNC events under one `Picture` lock so multi-rectangle updates land
/// atomically and wake the UI at most once. Returns `(saw_frame, stop_reason)`.
fn show_batch(
    events: Vec<VncEvent>, link: &Link, converter: &Converter, sharing: bool,
) -> Result<(bool, Option<String>)> {
    let mut saw_frame = false;
    let mut clipboards = Vec::new();
    let mut stop_reason = None;
    let mut has_visual = false;
    for event in &events {
        if matches!(
            event,
            VncEvent::SetResolution(_)
                | VncEvent::DesktopUpdate(vnc::DesktopUpdate { layout: Some(_), .. })
                | VncEvent::RawImage(..)
                | VncEvent::Copy(..)
        ) {
            has_visual = true;
            break;
        }
    }
    if has_visual {
        link.draw(|picture| -> Result<()> {
            for event in events {
                match event {
                    VncEvent::SetResolution(screen) => {
                        saw_frame = true;
                        picture.resize(screen.width.into(), screen.height.into())?;
                    }
                    // A server that changes its layout on its own (wayvnc): the picture follows.
                    VncEvent::DesktopUpdate(vnc::DesktopUpdate { layout: Some(layout), .. }) => {
                        saw_frame = true;
                        picture.resize(layout.width.into(), layout.height.into())?;
                    }
                    VncEvent::RawImage(rect, data) => {
                        saw_frame = true;
                        converter.put_into(picture, &rect, &data);
                    }
                    VncEvent::Copy(to, from) => {
                        saw_frame = true;
                        picture.copy(
                            (to.x.into(), to.y.into()),
                            (from.x.into(), from.y.into()),
                            to.width.into(),
                            to.height.into(),
                        );
                    }
                    VncEvent::Text(text) if sharing && text.len() <= MAX_CLIPBOARD => clipboards.push(text),
                    VncEvent::Error(reason) => {
                        stop_reason = Some(format!("The connection ended: {reason}"));
                        break;
                    }
                    // Not asked for (Tight, cursor shapes), or not shared (the server's clipboard).
                    _ => {}
                }
            }
            Ok(())
        })?;
    } else {
        for event in events {
            match event {
                VncEvent::Text(text) if sharing && text.len() <= MAX_CLIPBOARD => clipboards.push(text),
                VncEvent::Error(reason) => {
                    stop_reason = Some(format!("The connection ended: {reason}"));
                    break;
                }
                _ => {}
            }
        }
    }
    for text in clipboards {
        link.send(DesktopEvent::Clipboard(super::for_this_pc(&text)));
    }
    Ok((saw_frame, stop_reason))
}

/// The VNC pointer: one message carries the position and every button held.
#[derive(Default)]
struct Pointer {
    x: u16,
    y: u16,
    moved: bool,
    buttons: u8,
    held: HashSet<u32>,
    /// Wheel movement short of a notch (120), down and across: a touchpad sends many small
    /// steps that add up.
    wheel: [i32; 2],
}

impl Pointer {
    fn message(&self, buttons: u8) -> X11Event {
        X11Event::PointerEvent(ClientMouseEvent { position_x: self.x, position_y: self.y, bottons: buttons })
    }

    fn events(&mut self, input: Input) -> smallvec::SmallVec<[X11Event; 2]> {
        let key = |keysym: u32, down: bool| X11Event::KeyEvent(ClientKeyEvent { keycode: keysym, down });
        match input {
            Input::Key { key: Key::Char(c), down: true } => {
                let keysym = keys::keysym_for_char(c);
                smallvec::smallvec![key(keysym, true), key(keysym, false)]
            }
            Input::Key { key: Key::Char(_), down: false } => smallvec::SmallVec::new(),
            Input::Key { key: Key::Code(code), down } => {
                if down {
                    self.held.insert(code.keysym);
                } else {
                    self.held.remove(&code.keysym);
                }
                smallvec::smallvec![key(code.keysym, down)]
            }
            Input::Pointer { x, y } => {
                if self.moved && (self.x, self.y) == (x, y) {
                    return smallvec::SmallVec::new();
                }
                self.moved = true;
                (self.x, self.y) = (x, y);
                smallvec::smallvec![self.message(self.buttons)]
            }
            Input::Button { button, down } => {
                let bit = match button {
                    Button::Left => 1,
                    Button::Middle => 2,
                    Button::Right => 4,
                };
                self.buttons = if down { self.buttons | bit } else { self.buttons & !bit };
                smallvec::smallvec![self.message(self.buttons)]
            }
            // Each notch is a press and release of button 4 (up), 5 (down), 6 (left) or 7 (right).
            Input::Wheel { vertical, amount } => {
                let bit = match (vertical, amount > 0) {
                    (true, true) => 8,
                    (true, false) => 16,
                    (false, true) => 64,
                    (false, false) => 32,
                };
                let rest = &mut self.wheel[usize::from(!vertical)];
                // Turning back starts over, so the first step the other way isn't lost.
                if (*rest > 0) != (amount > 0) {
                    *rest = 0;
                }
                *rest += i32::from(amount);
                let notches = rest.abs() / 120;
                *rest %= 120;
                (0..notches).flat_map(|_| [self.message(self.buttons | bit), self.message(self.buttons)]).collect()
            }
            Input::ReleaseAll => {
                let mut events: smallvec::SmallVec<[X11Event; 2]> = self.held.drain().map(|keysym| key(keysym, false)).collect();
                if self.buttons != 0 {
                    self.buttons = 0;
                    events.push(self.message(0));
                }
                events
            }
            // Handled by the session loop.
            Input::Resize { .. } | Input::Clipboard(_) | Input::ShareClipboard(_) | Input::Close => smallvec::SmallVec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::Protocol;
    use crate::desktop::tests::{rfb_accept, target};

    const TEST_TIMEOUT: Duration = Duration::from_millis(200);

    /// A link whose events the test reads; the receiver must outlive the connection.
    fn link() -> (Link, futures::channel::mpsc::UnboundedReceiver<DesktopEvent>) {
        let (events, receiver) = futures::channel::mpsc::unbounded();
        let (_input, input) = tokio::sync::mpsc::unbounded_channel();
        (Link { events, input, picture: Default::default(), pending: Default::default(), active: Default::default(), draws: Default::default() }, receiver)
    }

    async fn connect_within(target: &Target, link: &Link) -> Result<VncClient, VncError> {
        connect(target, link, target.password.clone(), None, Typed::default(), Arc::default(), TEST_TIMEOUT).await.map(|(client, _)| client)
    }

    #[tokio::test]
    async fn a_server_that_never_speaks_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        // Accepted, then silent: the socket stays open until the test ends.
        let server = tokio::spawn(async move { listener.accept().await.unwrap() });
        let (link, _events) = link();
        let result = tokio::time::timeout(Duration::from_secs(3), connect_within(&target, &link))
            .await
            .expect("the handshake must give up on its own");
        assert!(matches!(result, Err(VncError::General(reason)) if reason == TIMED_OUT));
        drop(server);
    }

    #[tokio::test]
    async fn the_sign_in_prompt_does_not_count_towards_the_timeout() {
        use futures::StreamExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        target.password = None;
        let server = tokio::spawn(async move { rfb_accept(&listener, true).await });
        let (link, mut events) = link();
        // The user takes several timeouts to type the password.
        let user = async {
            while let Some(event) = events.next().await {
                if let DesktopEvent::Prompt(super::super::DesktopPrompt::SignIn { reply, .. }) = event {
                    tokio::time::sleep(TEST_TIMEOUT * 4).await;
                    let answer = super::super::SignIn { user: None, password: Zeroizing::new("test".into()), remember: false };
                    reply.send(Some(answer)).ok().unwrap();
                    return;
                }
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), futures::future::join(connect_within(&target, &link), user))
            .await
            .expect("sign-in round trip");
        assert!(result.is_ok(), "signed in after a slow answer: {:?}", result.err());
        let _socket = server.await.unwrap();
    }

    #[test]
    fn fewer_colors_become_full_bgra() {
        // RGB565 white, pure red, and black.
        let medium = pixel_format(Quality::Medium);
        let pixels = [0xffff_u16, 0xf800, 0x0000].iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(to_bgra(&pixels, &medium), &[255, 255, 255, 255, 0, 0, 255, 255, 0, 0, 0, 255]);
        // BGR233: blue in the top two bits, green in the middle three, red in the low three.
        let low = pixel_format(Quality::Low);
        assert_eq!(to_bgra(&[0b1100_0000, 0b0000_0111], &low), &[255, 0, 0, 255, 0, 0, 255, 255]);
        // Full color forces alpha to 0xff.
        let high = pixel_format(Quality::High);
        assert_eq!(to_bgra(&[1, 2, 3, 0], &high), &[1, 2, 3, 255]);
    }

    #[test]
    fn lut_converter_is_bit_exact_for_all_8bit_and_16bit_pixels() {
        let reference = |value: u32, format: &PixelFormat| -> [u8; 4] {
            let scale = |v: u32, max: u16| (v * 255 / u32::from(max.max(1))) as u8;
            let ch = |shift: u8, max: u16| scale((value >> shift) & u32::from(max), max);
            [
                ch(format.blue_shift, format.blue_max),
                ch(format.green_shift, format.green_max),
                ch(format.red_shift, format.red_max),
                0xff,
            ]
        };

        let low = pixel_format(Quality::Low);
        let all_8: Vec<u8> = (0..=255u8).collect();
        let mut p8 = Picture::default();
        p8.resize(256, 1).unwrap();
        let rect8 = vnc::Rect { x: 0, y: 0, width: 256, height: 1 };
        let conv8 = Converter::new(&low);
        conv8.put_into(&mut p8, &rect8, &all_8);
        for (i, px) in p8.bgra.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(*px, reference(i as u32, &low), "8-bit pixel {i}");
        }
        // Take tiles, then re-apply identical 8-bit frame: no tiles marked dirty.
        p8.take_tiles(None);
        let v8 = p8.version;
        conv8.put_into(&mut p8, &rect8, &all_8);
        assert_eq!(p8.version, v8);
        assert!(p8.take_tiles(Some(p8.grid())).tiles.is_empty());

        let medium = pixel_format(Quality::Medium);
        let all_16: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
        let mut p16 = Picture::default();
        p16.resize(256, 256).unwrap();
        let rect16 = vnc::Rect { x: 0, y: 0, width: 256, height: 256 };
        let conv16 = Converter::new(&medium);
        conv16.put_into(&mut p16, &rect16, &all_16);
        for (i, px) in p16.bgra.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(*px, reference(i as u32, &medium), "16-bit pixel {i}");
        }
        // Take tiles, then re-apply identical 16-bit frame: no tiles marked dirty.
        p16.take_tiles(None);
        let v16 = p16.version;
        conv16.put_into(&mut p16, &rect16, &all_16);
        assert_eq!(p16.version, v16);
        assert!(p16.take_tiles(Some(p16.grid())).tiles.is_empty());
    }

    #[test]
    #[ignore = "VNC pixel conversion micro-benchmark"]
    fn bench_pixel_conversion_1080p() {
        let (w, h) = (1920u32, 1080u32);
        let pixels = (w * h) as usize;
        let frames = 20;
        let src_16: Vec<u8> = (0..pixels * 2).map(|i| (i * 31) as u8).collect();
        let src_8: Vec<u8> = (0..pixels).map(|i| (i * 17) as u8).collect();
        let medium = pixel_format(Quality::Medium);
        let low = pixel_format(Quality::Low);
        let rect = vnc::Rect { x: 0, y: 0, width: w as u16, height: h as u16 };
        let mut p = Picture::default();
        p.resize(w, h).unwrap();

        let conv_16 = Converter::new(&medium);
        let t0 = std::time::Instant::now();
        for _ in 0..frames {
            conv_16.put_into(&mut p, &rect, &src_16);
        }
        let direct_16 = t0.elapsed();

        let conv_8 = Converter::new(&low);
        let t0 = std::time::Instant::now();
        for _ in 0..frames {
            conv_8.put_into(&mut p, &rect, &src_8);
        }
        let direct_8 = t0.elapsed();
        std::hint::black_box(&p.bgra);

        eprintln!("1080p x {frames}: RGB565 direct={direct_16:?}; BGR233 direct={direct_8:?}");
    }

    #[test]
    fn small_wheel_steps_add_up_to_notches() {
        let mut pointer = Pointer::default();
        let notches = |events: smallvec::SmallVec<[X11Event; 2]>| events.len() / 2;
        // A touchpad's small steps: nothing until they make a notch.
        assert_eq!(notches(pointer.events(Input::Wheel { vertical: true, amount: 60 })), 0);
        assert_eq!(notches(pointer.events(Input::Wheel { vertical: true, amount: 60 })), 1);
        // A mouse notch is one notch; three at once are three.
        assert_eq!(notches(pointer.events(Input::Wheel { vertical: true, amount: 120 })), 1);
        assert_eq!(notches(pointer.events(Input::Wheel { vertical: true, amount: 360 })), 3);
        // Turning back isn't held up by what was left the other way.
        pointer.events(Input::Wheel { vertical: true, amount: 100 });
        assert_eq!(notches(pointer.events(Input::Wheel { vertical: true, amount: -120 })), 1);
    }

    #[test]
    fn focus_loss_releases_shortcut_keys_and_mouse_buttons() {
        let mut pointer = Pointer::default();
        let a = keys::from_keystroke("a", None, true, false).unwrap();
        pointer.events(Input::Key { key: Key::Code(keys::CONTROL), down: true });
        pointer.events(Input::Key { key: a, down: true });
        pointer.events(Input::Button { button: Button::Left, down: true });
        let released = pointer.events(Input::ReleaseAll);
        let keys: HashSet<u32> = released
            .iter()
            .filter_map(|e| match e {
                X11Event::KeyEvent(e) if !e.down => Some(e.keycode),
                _ => None,
            })
            .collect();
        assert_eq!(keys, [keys::CONTROL.keysym, 'a' as u32].into_iter().collect());
        assert!(released.iter().any(|e| matches!(e, X11Event::PointerEvent(e) if e.bottons == 0)));
        assert!(pointer.events(Input::ReleaseAll).is_empty());
    }

    /// The shortcut that closes a session leaves Ctrl and Shift down on the desktop: they are let
    /// go before the connection ends, as x11vnc and others keep them down otherwise.
    #[tokio::test]
    async fn closing_the_pane_releases_the_keys_held_on_the_desktop() {
        use futures::StreamExt as _;
        use tokio::io::AsyncReadExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        target.password = None;
        let (pressed, both_down) = futures::channel::oneshot::channel();
        // Returns the keys still down when the viewer has gone.
        let server = tokio::spawn(async move {
            let mut socket = rfb_accept(&listener, false).await;
            let (mut down, mut pressed) = (HashSet::new(), Some(pressed));
            while let Ok(message) = socket.read_u8().await {
                match message {
                    0 => drop(socket.read_exact(&mut [0; 19]).await.unwrap()),
                    2 => {
                        socket.read_u8().await.unwrap();
                        let count = socket.read_u16().await.unwrap();
                        socket.read_exact(&mut vec![0; usize::from(count) * 4]).await.unwrap();
                    }
                    3 => drop(socket.read_exact(&mut [0; 9]).await.unwrap()),
                    4 => {
                        let is_down = socket.read_u8().await.unwrap() != 0;
                        socket.read_u16().await.unwrap();
                        let keysym = socket.read_u32().await.unwrap();
                        if is_down { down.insert(keysym) } else { down.remove(&keysym) };
                        if down.len() == 2 {
                            pressed.take().unwrap().send(()).unwrap();
                        }
                    }
                    other => panic!("unexpected RFB message {other}"),
                }
            }
            down
        });
        let mut connection = super::super::spawn(target);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match connection.events.next().await.expect("desktop event") {
                    DesktopEvent::Status(super::super::Status::Connected) => break,
                    DesktopEvent::Status(super::super::Status::Disconnected(reason)) => panic!("ended: {reason}"),
                    _ => {}
                }
            }
            for code in [keys::CONTROL, keys::SHIFT] {
                connection.send(Input::Key { key: Key::Code(code), down: true });
            }
            both_down.await.unwrap();
            // As `DesktopView::close` does.
            connection.send(Input::Close);
            drop(connection);
            let down = server.await.unwrap();
            assert!(down.is_empty(), "keys left down on the desktop: {down:x?}");
        })
        .await
        .expect("closing releases the keys and hangs up");
    }

    #[test]
    fn show_batch_applies_multiple_rects_under_one_picture_notification() {
        let (link, mut events) = link();
        let format = pixel_format(Quality::High);
        let converter = Converter::new(&format);
        let batch = vec![
            VncEvent::SetResolution(vnc::Screen { width: 4, height: 2 }),
            VncEvent::RawImage(vnc::Rect { x: 0, y: 0, width: 2, height: 1 }, vec![1, 2, 3, 0, 4, 5, 6, 0]),
            VncEvent::RawImage(vnc::Rect { x: 2, y: 1, width: 2, height: 1 }, vec![7, 8, 9, 0, 10, 11, 12, 0]),
        ];
        let (saw_frame, stop) = show_batch(batch, &link, &converter, true).unwrap();
        assert!(saw_frame && stop.is_none());
        assert!(matches!(events.try_recv(), Ok(DesktopEvent::Picture)));
        assert!(events.try_recv().is_err(), "one notification for the whole batch");
        let p = link.picture.lock().unwrap();
        assert_eq!(&p.bgra[0..8], &[1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(&p.bgra[(4 + 2) * 4..(4 + 4) * 4], &[7, 8, 9, 255, 10, 11, 12, 255]);
    }

    #[tokio::test]
    async fn vnc_asks_for_the_next_update_immediately_after_idle() {
        use futures::StreamExt as _;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        target.password = None;
        let (gap_tx, gap_rx) = futures::channel::oneshot::channel();
        let _server = tokio::spawn(async move {
            let mut socket = rfb_accept(&listener, false).await;
            let mut requests = 0usize;
            let mut sent_at = None;
            while let Ok(message) = socket.read_u8().await {
                match message {
                    0 => drop(socket.read_exact(&mut [0; 19]).await.unwrap()),
                    2 => {
                        socket.read_u8().await.unwrap();
                        let count = socket.read_u16().await.unwrap();
                        socket.read_exact(&mut vec![0; usize::from(count) * 4]).await.unwrap();
                    }
                    3 => {
                        socket.read_exact(&mut [0; 9]).await.unwrap();
                        requests += 1;
                        if requests == 1 {
                            // Answer the initial whole-screen request right away.
                            socket.write_all(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 1, 2, 3, 0, 4, 5, 6, 0]).await.unwrap();
                        } else if requests == 2 {
                            // Hold the incremental request past REFRESH so the desktop is idle.
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            sent_at = Some(std::time::Instant::now());
                            socket.write_all(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 9, 8, 7, 0, 6, 5, 4, 0]).await.unwrap();
                        } else if requests == 3 {
                            let _ = gap_tx.send(sent_at.unwrap().elapsed());
                            return;
                        }
                    }
                    other => panic!("unexpected RFB message {other}"),
                }
            }
        });
        let mut connection = super::super::spawn(target);
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut got_second = false;
            while !got_second {
                match connection.events.next().await.expect("desktop event") {
                    DesktopEvent::Picture => {
                        connection.drawn();
                        got_second = connection.picture.lock().unwrap().bgra[0] == 9;
                    }
                    DesktopEvent::Status(super::super::Status::Disconnected(r)) => panic!("ended: {r}"),
                    _ => {}
                }
            }
            let gap = gap_rx.await.expect("third refresh request");
            assert!(gap < Duration::from_millis(20), "post-idle refresh waited {gap:?} instead of sending immediately");
        })
        .await
        .expect("immediate post-idle refresh");
    }

    #[test]
    fn pointer_deduplicates_unchanged_coordinates_and_coalesces_moves() {
        let mut pointer = Pointer::default();
        assert_eq!(pointer.events(Input::Pointer { x: 10, y: 20 }).len(), 1);
        assert!(pointer.events(Input::Pointer { x: 10, y: 20 }).is_empty());
        assert_eq!(pointer.events(Input::Pointer { x: 11, y: 20 }).len(), 1);

        let mut batch = vec![
            Input::Pointer { x: 1, y: 2 },
            Input::Pointer { x: 3, y: 4 },
            Input::Button { button: Button::Left, down: true },
            Input::Clipboard("a".into()),
            Input::Clipboard("b".into()),
        ];
        coalesce_inputs(&mut batch);
        assert_eq!(batch.len(), 3);
        assert!(matches!(batch[0], Input::Pointer { x: 3, y: 4 }));
        assert!(matches!(batch[1], Input::Button { button: Button::Left, down: true }));
        assert!(matches!(&batch[2], Input::Clipboard(t) if t == "b"));
    }
}
