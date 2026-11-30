//! macOS: the key that types a character in the current input source's keyboard layout, as a
//! PC scancode.
//!
//! gpui doesn't say which key was pressed, only what it typed. So Komando asks the layout what
//! each key types (`UCKeyTranslate`, as gpui does to name keys) and picks the key that types
//! the character: on a German Mac `z` is the key with virtual key code `kVK_ANSI_Y`, where a
//! US Mac has Y, scancode 0x15.

/// `UCKeyTranslate`'s modifier states (Carbon's modifier bits shifted right by 8).
const NO_MODIFIERS: u32 = 0;
const COMMAND: u32 = 0x01;
const SHIFT: u32 = 0x02;

/// Mac virtual key codes (`kVK_…`) of keys that type characters, with their PC scancodes
/// (set 1). Not the key left of 1 and the one between left Shift and Z: which of
/// `kVK_ANSI_Grave` and `kVK_ISO_Section` each of them is depends on the keyboard, so their
/// characters keep their places on a US keyboard.
const KEYS: [(u16, u16); 49] = [
    (0x00, 0x1e), // A
    (0x01, 0x1f), // S
    (0x02, 0x20), // D
    (0x03, 0x21), // F
    (0x04, 0x23), // H
    (0x05, 0x22), // G
    (0x06, 0x2c), // Z
    (0x07, 0x2d), // X
    (0x08, 0x2e), // C
    (0x09, 0x2f), // V
    (0x0b, 0x30), // B
    (0x0c, 0x10), // Q
    (0x0d, 0x11), // W
    (0x0e, 0x12), // E
    (0x0f, 0x13), // R
    (0x10, 0x15), // Y
    (0x11, 0x14), // T
    (0x12, 0x02), // 1
    (0x13, 0x03), // 2
    (0x14, 0x04), // 3
    (0x15, 0x05), // 4
    (0x16, 0x07), // 6
    (0x17, 0x06), // 5
    (0x18, 0x0d), // =
    (0x19, 0x0a), // 9
    (0x1a, 0x08), // 7
    (0x1b, 0x0c), // -
    (0x1c, 0x09), // 8
    (0x1d, 0x0b), // 0
    (0x1e, 0x1b), // ]
    (0x1f, 0x18), // O
    (0x20, 0x16), // U
    (0x21, 0x1a), // [
    (0x22, 0x17), // I
    (0x23, 0x19), // P
    (0x25, 0x26), // L
    (0x26, 0x24), // J
    (0x27, 0x28), // '
    (0x28, 0x25), // K
    (0x29, 0x27), // ;
    (0x2a, 0x2b), // \
    (0x2b, 0x33), // ,
    (0x2c, 0x35), // /
    (0x2d, 0x31), // N
    (0x2e, 0x32), // M
    (0x2f, 0x34), // .
    (0x5d, 0x7d), // JIS ¥
    (0x5e, 0x73), // JIS _
    (0x5f, 0x7e), // JIS keypad ,
];

/// The scancode of the key that types `c`, given what each key types with a `UCKeyTranslate`
/// modifier state: unshifted, then with Shift, then with Command (layouts such as
/// "Dvorak – QWERTY ⌘" and non-Latin ones type Latin letters with it, and gpui names keys
/// that way while Command is down). Keys that need Option aren't counted: a shortcut on them
/// would arrive without it.
fn scancode_in(c: char, types: impl Fn(u16, u32) -> Option<char>) -> Option<u16> {
    [NO_MODIFIERS, SHIFT, COMMAND, COMMAND | SHIFT]
        .into_iter()
        .find_map(|modifiers| KEYS.iter().find(|(key, _)| types(*key, modifiers) == Some(c)).map(|(_, scancode)| *scancode))
}

/// The key that types `c` in the current keyboard layout. `None` when the layout has no
/// Unicode key layout data, or no key types `c`.
#[cfg(target_os = "macos")]
pub(super) fn scancode(c: char) -> Option<u16> {
    // Text Input Sources may only be asked on the main thread: elsewhere macOS aborts the
    // process (as it did the unit tests, which run on threads of their own). Key events arrive
    // on the main thread; anything else gets the US position.
    if !ffi::on_main_thread() {
        return None;
    }
    let layout = ffi::Layout::current()?;
    scancode_in(c, |key, modifiers| layout.types(key, modifiers))
}

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::c_void;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
        fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
        fn UCKeyTranslate(
            layout: *const c_void,
            virtual_key_code: u16,
            key_action: u16,
            modifier_key_state: u32,
            keyboard_type: u32,
            key_translate_options: u32,
            dead_key_state: *mut u32,
            max_string_length: usize,
            actual_string_length: *mut usize,
            unicode_string: *mut u16,
        ) -> i32;
        fn LMGetKbdType() -> u8;
        static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    }

    unsafe extern "C" {
        fn pthread_main_np() -> i32;
    }

    pub(super) fn on_main_thread() -> bool {
        // SAFETY: takes nothing and only reports whether this is the process's main thread.
        unsafe { pthread_main_np() != 0 }
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFRelease(object: *const c_void);
    }

    const KEY_ACTION_DOWN: u16 = 0;
    /// `kUCKeyTranslateNoDeadKeysMask`: a dead key gives its own character.
    const NO_DEAD_KEYS: u32 = 1;

    /// The current input source's keyboard layout, held while keys are looked up in it.
    pub(super) struct Layout {
        source: *const c_void,
        data: *const c_void,
        keyboard_type: u32,
    }

    impl Layout {
        pub(super) fn current() -> Option<Self> {
            // SAFETY: Text Input Source lookups on the UI thread (where key events arrive). The
            // source is released in `drop`; the layout data belongs to it (a Get, not a Copy).
            unsafe {
                let source = TISCopyCurrentKeyboardLayoutInputSource();
                if source.is_null() {
                    return None;
                }
                let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
                if data.is_null() {
                    CFRelease(source);
                    return None;
                }
                Some(Self { source, data: CFDataGetBytePtr(data).cast(), keyboard_type: u32::from(LMGetKbdType()) })
            }
        }

        /// What `key` types with `modifiers`, when that is one character.
        pub(super) fn types(&self, key: u16, modifiers: u32) -> Option<char> {
            let mut dead_key_state = 0;
            let mut text = [0u16; 4];
            let mut length = 0;
            // SAFETY: `data` is the layout's `UCKeyboardLayout`, alive while `source` is held;
            // the output buffer and its length are ours.
            let status = unsafe {
                UCKeyTranslate(
                    self.data,
                    key,
                    KEY_ACTION_DOWN,
                    modifiers,
                    self.keyboard_type,
                    NO_DEAD_KEYS,
                    &mut dead_key_state,
                    text.len(),
                    &mut length,
                    text.as_mut_ptr(),
                )
            };
            if status != 0 || length != 1 {
                return None;
            }
            char::from_u32(text[0].into())
        }
    }

    impl Drop for Layout {
        fn drop(&mut self) {
            // SAFETY: the source from TISCopyCurrentKeyboardLayoutInputSource, released once.
            unsafe { CFRelease(self.source) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A German Mac layout, for the keys the tests use.
    fn german(key: u16, modifiers: u32) -> Option<char> {
        Some(match (key, modifiers & SHIFT != 0) {
            (0x06, false) => 'y',
            (0x10, false) => 'z',
            (0x1a, false) => '7',
            (0x1a, true) => '/',
            (0x29, false) => 'ö',
            (0x29, true) => 'Ö',
            (0x2b, true) => ';',
            _ => return None,
        })
    }

    /// A Russian Mac layout: Cyrillic, and Latin with Command.
    fn russian(key: u16, modifiers: u32) -> Option<char> {
        Some(match (key, modifiers & COMMAND != 0) {
            (0x06, false) => 'я',
            (0x06, true) => 'z',
            _ => return None,
        })
    }

    #[test]
    fn a_character_is_found_on_the_key_that_types_it() {
        // Z: the key US keyboards have Y on.
        assert_eq!(scancode_in('z', german), Some(0x15));
        assert_eq!(scancode_in('y', german), Some(0x2c));
        assert_eq!(scancode_in('ö', german), Some(0x27));
        // Shifted: / is Shift+7, ; is Shift+comma.
        assert_eq!(scancode_in('/', german), Some(0x08));
        assert_eq!(scancode_in(';', german), Some(0x33));
        assert_eq!(scancode_in('q', german), None);
        // Latin letters on a Cyrillic layout, as Command types them.
        assert_eq!(scancode_in('я', russian), Some(0x2c));
        assert_eq!(scancode_in('z', russian), Some(0x2c));
    }

    #[test]
    fn every_key_has_one_scancode() {
        let mut keys: Vec<u16> = KEYS.iter().map(|(key, _)| *key).collect();
        let mut scancodes: Vec<u16> = KEYS.iter().map(|(_, scancode)| *scancode).collect();
        keys.dedup();
        scancodes.sort_unstable();
        scancodes.dedup();
        assert_eq!((keys.len(), scancodes.len()), (KEYS.len(), KEYS.len()));
        assert!(keys.is_sorted());
    }
}
