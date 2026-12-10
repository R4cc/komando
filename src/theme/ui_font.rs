//! The interface font: the platform's own, as in other desktop apps, so Komando bundles none.
//!
//! On Windows and macOS GPUI's virtual `.SystemUIFont` is the platform's UI font (Segoe UI,
//! SF Pro). On Linux GPUI maps it to a family most desktops don't install and then walks a
//! fallback stack on every text run, so the family is settled once at startup instead: the one
//! fontconfig picks for `sans-serif`, then common desktop families, then bundled Inter.

use std::sync::OnceLock;

use gpui::{App, FontWeight};

/// The interface's light emphasis, between regular and semibold. Segoe UI has no Medium, and
/// DirectWrite resolves a Medium request to Semibold, the nearer heavier weight. Windows takes
/// Regular instead, as its own apps do; elsewhere the system fonts have a true Medium, or fall
/// back to Regular.
pub const MEDIUM: FontWeight = if cfg!(windows) { FontWeight::NORMAL } else { FontWeight::MEDIUM };

/// GPUI's name for the platform's UI font.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// The family settled by [`settle`], when it differs from `.SystemUIFont`.
static UI_FONT: OnceLock<&'static str> = OnceLock::new();

/// Linux desktops' usual UI families, tried in order when fontconfig names none GPUI has.
#[cfg(target_os = "linux")]
const LINUX_FALLBACKS: &[&str] = &["Ubuntu Sans", "Ubuntu", "Adwaita Sans", "Cantarell", "Noto Sans", "DejaVu Sans"];

/// Bundled, for a Linux system with none of the families above.
#[cfg(target_os = "linux")]
const BUNDLED_FALLBACK: &str = "Inter";

/// The interface font family.
pub fn ui_font() -> &'static str {
    UI_FONT.get().copied().unwrap_or(SYSTEM_UI_FONT)
}

/// The family to try first, looked up off the main thread before the text system exists: on
/// Linux the one fontconfig picks for `sans-serif`, elsewhere none.
pub fn candidate() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        fontconfig_sans_serif()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Settle the interface font once the bundled fonts are registered. Only Linux names a family;
/// the first call wins.
pub fn settle(candidate: Option<String>, cx: &App) {
    #[cfg(target_os = "linux")]
    {
        if UI_FONT.get().is_some() {
            return;
        }
        let installed = cx.text_system().all_font_names();
        let has = |name: &str| installed.iter().any(|installed| installed == name);
        let family: &'static str = match candidate.filter(|name| has(name)) {
            Some(name) => Box::leak(name.into_boxed_str()),
            None => match LINUX_FALLBACKS.iter().copied().find(|name| has(name)) {
                Some(name) => name,
                None => {
                    crate::ensure_bundled_font(BUNDLED_FALLBACK, cx);
                    BUNDLED_FALLBACK
                }
            },
        };
        log::info!("Interface font: {family}");
        let _ = UI_FONT.set(family);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (candidate, cx);
}

/// The family fontconfig matches for `sans-serif`, as `fc-match sans-serif` prints it. libfontconfig
/// is opened at run time, as GPUI does, and stays loaded: GPUI uses it too, and unloading a library
/// that has set up its own state is not safe.
#[cfg(target_os = "linux")]
fn fontconfig_sans_serif() -> Option<String> {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::{null, null_mut};

    type Pattern = *mut c_void;
    // FcMatchPattern and FcResultMatch.
    const MATCH_PATTERN: c_int = 0;
    const RESULT_MATCH: c_int = 0;

    // SAFETY: the signatures are fontconfig's public API; every pattern is checked for null and
    // destroyed once, and the family string is copied before its pattern is destroyed.
    unsafe {
        let lib = libloading::Library::new("libfontconfig.so.1").ok()?;
        let name_parse = *lib.get::<unsafe extern "C" fn(*const c_char) -> Pattern>(b"FcNameParse\0").ok()?;
        let config_substitute =
            *lib.get::<unsafe extern "C" fn(*mut c_void, Pattern, c_int) -> c_int>(b"FcConfigSubstitute\0").ok()?;
        let default_substitute = *lib.get::<unsafe extern "C" fn(Pattern)>(b"FcDefaultSubstitute\0").ok()?;
        let font_match = *lib.get::<unsafe extern "C" fn(*mut c_void, Pattern, *mut c_int) -> Pattern>(b"FcFontMatch\0").ok()?;
        let get_string =
            *lib.get::<unsafe extern "C" fn(Pattern, *const c_char, c_int, *mut *const c_char) -> c_int>(b"FcPatternGetString\0")
                .ok()?;
        let destroy = *lib.get::<unsafe extern "C" fn(Pattern)>(b"FcPatternDestroy\0").ok()?;
        std::mem::forget(lib);

        let pattern = name_parse(c"sans-serif".as_ptr());
        if pattern.is_null() {
            return None;
        }
        config_substitute(null_mut(), pattern, MATCH_PATTERN);
        default_substitute(pattern);
        let mut result = 0;
        let matched = font_match(null_mut(), pattern, &mut result);
        destroy(pattern);
        if matched.is_null() {
            return None;
        }
        let mut family: *const c_char = null();
        let name = (get_string(matched, c"family".as_ptr(), 0, &mut family) == RESULT_MATCH && !family.is_null())
            .then(|| CStr::from_ptr(family).to_string_lossy().into_owned());
        destroy(matched);
        name.filter(|name| !name.is_empty())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn fontconfig_names_a_sans_serif_family_when_installed() {
        let Some(family) = super::fontconfig_sans_serif() else { return };
        assert!(!family.trim().is_empty());
        assert_ne!(family, "sans-serif");
    }
}
