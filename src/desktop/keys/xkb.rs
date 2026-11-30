//! Linux: the key that types a character in the keyboard layout of the X server or Wayland
//! compositor Komando runs on, as a PC scancode.
//!
//! gpui doesn't say which key was pressed, only what it typed, and keeps its keymap to itself.
//! So Komando fetches the same keymap over a connection of its own (once, and again when gpui
//! reports a layout the keymap doesn't have) and looks the character up in the layout gpui
//! reports in use: on a German keyboard `z` is the key evdev calls `KEY_Y`, scancode 0x15.

use std::cell::RefCell;

use xkbcommon::xkb;

thread_local! {
    /// The layout gpui reports in use, by name ("German"), as the keymap names its layouts.
    static LAYOUT: RefCell<String> = RefCell::default();
    static KEYMAP: RefCell<Option<Fetched>> = RefCell::default();
}

/// The display server's keymap, and the layout that was in use when it was fetched: a keymap
/// without that layout isn't fetched again until another one is.
struct Fetched {
    keymap: Option<xkb::Keymap>,
    for_layout: String,
}

pub(super) fn note_layout(name: &str) {
    LAYOUT.with_borrow_mut(|layout| {
        if layout != name {
            name.clone_into(layout);
        }
    });
}

/// The scancode of the key that types `c` in the layout in use. `None` before gpui has
/// reported a layout (and so in tests), without a display server, or when no key types `c`.
pub(super) fn scancode(c: char) -> Option<u16> {
    LAYOUT.with_borrow(|layout| KEYMAP.with_borrow_mut(|fetched| lookup(fetched, layout, fetch, c)))
}

/// The scancode for `c` in `layout`, fetching the keymap first when there is none yet or it
/// lacks `layout` (switched to since), unless it was fetched for `layout` already.
fn lookup(fetched: &mut Option<Fetched>, layout: &str, fetch: impl FnOnce() -> Option<xkb::Keymap>, c: char) -> Option<u16> {
    if layout.is_empty() {
        return None;
    }
    let current = fetched.as_ref().is_some_and(|fetched| {
        fetched.for_layout == layout || fetched.keymap.as_ref().is_some_and(|keymap| layout_index(keymap, layout).is_some())
    });
    if !current {
        *fetched = Some(Fetched { keymap: fetch(), for_layout: layout.to_owned() });
    }
    let keymap = fetched.as_ref()?.keymap.as_ref()?;
    scancode_in(keymap, layout_index(keymap, layout).unwrap_or(0), c)
}

/// The index of the layout named `name` in `keymap`.
fn layout_index(keymap: &xkb::Keymap, name: &str) -> Option<xkb::LayoutIndex> {
    (0..keymap.num_layouts()).find(|&i| keymap.layout_get_name(i) == name)
}

/// The scancode of the key that types `c` in `layout` of `keymap`, unshifted or with Shift.
/// Keys that need AltGr aren't counted: a shortcut on them would arrive without it.
fn scancode_in(keymap: &xkb::Keymap, layout: xkb::LayoutIndex, c: char) -> Option<u16> {
    let keysym = xkb::utf32_to_keysym(c as u32);
    if keysym == xkb::Keysym::NoSymbol {
        return None;
    }
    let keycodes = keymap.min_keycode().raw()..=keymap.max_keycode().raw();
    (0..2).find_map(|level| {
        keycodes.clone().find_map(|raw| {
            let keycode = xkb::Keycode::new(raw);
            if keymap.key_get_syms_by_level(keycode, layout, level).contains(&keysym) { evdev_scancode(raw.checked_sub(8)?) } else { None }
        })
    })
}

/// The PC scancode (set 1) of an evdev key code (an XKB keycode less 8), for keys that type
/// characters.
fn evdev_scancode(code: u32) -> Option<u16> {
    Some(match code {
        // Escape to F12: Linux numbered these keys by their set-1 scancodes.
        1..=88 => code as u16,
        // KEY_RO: \ on Japanese keyboards, / on Brazilian ones.
        89 => 0x73,
        // KEY_KPCOMMA: the keypad's . on Brazilian keyboards.
        121 => 0x7e,
        // KEY_YEN: ¥ on Japanese keyboards.
        124 => 0x7d,
        _ => return None,
    })
}

/// The keymap of the display server gpui uses: Wayland when `WAYLAND_DISPLAY` is set, as gpui
/// decides, else X11.
fn fetch() -> Option<xkb::Keymap> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty());
    let keymap = if wayland { wayland::keymap(&context).or_else(|| x11_keymap(&context)) } else { x11_keymap(&context) };
    if keymap.is_none() {
        log::warn!("no keyboard layout from the display server: remote desktop shortcuts use US key positions");
    }
    keymap
}

fn x11_keymap(context: &xkb::Context) -> Option<xkb::Keymap> {
    use xkb::x11;
    let (connection, _) = x11rb::xcb_ffi::XCBConnection::connect(None).ok()?;
    let (mut major, mut minor, mut event, mut error) = (0, 0, 0, 0);
    let set_up = x11::setup_xkb_extension(
        &connection,
        x11::MIN_MAJOR_XKB_VERSION,
        x11::MIN_MINOR_XKB_VERSION,
        x11::SetupXkbExtensionFlags::NoFlags,
        &mut major,
        &mut minor,
        &mut event,
        &mut error,
    );
    let device = x11::get_core_keyboard_device_id(&connection);
    if !set_up || device < 0 {
        return None;
    }
    let keymap = x11::keymap_new_from_device(context, &connection, device, xkb::KEYMAP_COMPILE_NO_FLAGS);
    (!keymap.get_raw_ptr().is_null()).then_some(keymap)
}

/// The keymap a Wayland compositor gives every keyboard of its first seat.
mod wayland {
    use std::os::fd::OwnedFd;

    use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_seat::{self, WlSeat};
    use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
    use xkbcommon::xkb;

    #[derive(Default)]
    struct State {
        seat: bool,
        keyboard: bool,
        keymap: Option<(OwnedFd, u32)>,
    }

    pub(super) fn keymap(context: &xkb::Context) -> Option<xkb::Keymap> {
        let connection = Connection::connect_to_env().ok()?;
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut state = State::default();
        // The seat, then its keyboard, then the keyboard's keymap.
        for _ in 0..3 {
            queue.roundtrip(&mut state).ok()?;
            if state.keymap.is_some() {
                break;
            }
        }
        let (fd, size) = state.keymap.filter(|(_, size)| *size > 0)?;
        // SAFETY: the compositor's keymap file and its size, as wl_keyboard.keymap gives them;
        // the file is mapped privately and read only while the keymap is compiled.
        unsafe { xkb::Keymap::new_from_fd(context, fd, size as usize, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS) }.ok().flatten()
    }

    impl Dispatch<WlRegistry, ()> for State {
        fn event(state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, queue: &QueueHandle<Self>) {
            if let wl_registry::Event::Global { name, interface, version } = event
                && interface == "wl_seat"
                && !state.seat
            {
                state.seat = true;
                registry.bind::<WlSeat, _, _>(name, version.min(5), queue, ());
            }
        }
    }

    impl Dispatch<WlSeat, ()> for State {
        fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, queue: &QueueHandle<Self>) {
            if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event
                && capabilities.contains(wl_seat::Capability::Keyboard)
                && !state.keyboard
            {
                state.keyboard = true;
                seat.get_keyboard(queue, ());
            }
        }
    }

    impl Dispatch<WlKeyboard, ()> for State {
        fn event(state: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } = event {
                state.keymap = Some((fd, size));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two layouts, as a keymap with US and German has them: the letter keys between T and U
    /// and left of X, the 7 key, and the key right of L.
    const KEYMAP: &str = r#"xkb_keymap {
        xkb_keycodes { minimum = 8; maximum = 255; <AE07> = 16; <AD06> = 29; <AC10> = 47; <AB01> = 52; <AB08> = 59; };
        xkb_types {
            type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; };
            type "ALPHABETIC" { modifiers = Shift + Lock; map[Shift] = Level2; map[Lock] = Level2; };
            type "FOUR_LEVEL" { modifiers = Shift + Mod5; map[Shift] = Level2; map[Mod5] = Level3; map[Shift + Mod5] = Level4; };
        };
        xkb_compat { };
        xkb_symbols {
            name[Group1] = "English (US)";
            name[Group2] = "German";
            key <AE07> { [ 7, ampersand ], [ 7, slash, braceleft, NoSymbol ] };
            key <AD06> { [ y, Y ], [ z, Z ] };
            key <AC10> { [ semicolon, colon ], [ odiaeresis, Odiaeresis ] };
            key <AB01> { [ z, Z ], [ y, Y ] };
            key <AB08> { [ comma, less ], [ comma, semicolon ] };
        };
    };"#;

    fn keymap() -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_string(&context, KEYMAP.into(), xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS).expect("keymap")
    }

    #[test]
    fn a_character_is_found_on_the_key_that_types_it_in_the_layout_in_use() {
        let keymap = keymap();
        let german = layout_index(&keymap, "German").unwrap();
        let us = layout_index(&keymap, "English (US)").unwrap();
        // Z: the key US keyboards have Y on.
        assert_eq!(scancode_in(&keymap, german, 'z'), Some(0x15));
        assert_eq!(scancode_in(&keymap, us, 'z'), Some(0x2c));
        assert_eq!(scancode_in(&keymap, german, 'ö'), Some(0x27));
        assert_eq!(scancode_in(&keymap, german, 'Ö'), Some(0x27));
        // Shifted characters: / is Shift+7 in German, ; is Shift+comma.
        assert_eq!(scancode_in(&keymap, german, '/'), Some(0x08));
        assert_eq!(scancode_in(&keymap, german, ';'), Some(0x33));
        assert_eq!(scancode_in(&keymap, us, ';'), Some(0x27));
        // AltGr characters and characters the layout lacks: not found.
        assert_eq!(scancode_in(&keymap, german, '{'), None);
        assert_eq!(scancode_in(&keymap, us, 'ö'), None);
        assert_eq!(layout_index(&keymap, "French"), None);
    }

    #[test]
    fn evdev_codes_of_character_keys_are_pc_scancodes() {
        // KEY_1, KEY_Y, KEY_Z, KEY_102ND (< > | on European keyboards), KEY_RO, KEY_YEN.
        assert_eq!(evdev_scancode(2), Some(0x02));
        assert_eq!(evdev_scancode(21), Some(0x15));
        assert_eq!(evdev_scancode(44), Some(0x2c));
        assert_eq!(evdev_scancode(86), Some(0x56));
        assert_eq!(evdev_scancode(89), Some(0x73));
        assert_eq!(evdev_scancode(124), Some(0x7d));
        assert_eq!(evdev_scancode(0), None);
        assert_eq!(evdev_scancode(240), None);
    }

    #[test]
    fn the_keymap_is_fetched_again_only_for_a_layout_it_lacks() {
        let fetches = std::cell::Cell::new(0);
        let fetch = || {
            fetches.set(fetches.get() + 1);
            Some(keymap())
        };
        let mut fetched = None;
        // Before gpui reports a layout (and so in the tests elsewhere): nothing.
        assert_eq!(scancode('z'), None);
        assert_eq!(lookup(&mut fetched, "", fetch, 'z'), None);
        assert_eq!(fetches.get(), 0);
        assert_eq!(lookup(&mut fetched, "German", fetch, 'z'), Some(0x15));
        assert_eq!(lookup(&mut fetched, "English (US)", fetch, 'z'), Some(0x2c));
        assert_eq!(fetches.get(), 1);
        // A layout the keymap lacks: fetched again once, then the first layout.
        assert_eq!(lookup(&mut fetched, "French", fetch, 'z'), Some(0x2c));
        assert_eq!(lookup(&mut fetched, "French", fetch, 'z'), Some(0x2c));
        assert_eq!(fetches.get(), 2);
        // No display server: US positions, from `keys`.
        let mut fetched = None;
        assert_eq!(lookup(&mut fetched, "German", || None, 'z'), None);
    }
}
