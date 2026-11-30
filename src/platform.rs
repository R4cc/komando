//! Small Windows-only touches gpui doesn't cover.

mod drag_preview;
pub use drag_preview::DragPreview;

/// Shared executable resources: Windows retains these handles for the process lifetime.
/// Set both sizes so the taskbar and Alt+Tab agree, including detached desktop windows.
#[cfg(windows)]
pub fn set_app_icon(window: &gpui::Window, icon: crate::model::AppIcon) {
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, SendMessageW, WM_GETICON, WM_SETICON},
        },
        core::PCWSTR,
    };
    let Some(handle) = window_handle(window) else { return };
    let resource = match icon { crate::model::AppIcon::Dark => 1, crate::model::AppIcon::Light => 2 };
    let hwnd = HWND(handle as *mut _);
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        for (kind, size) in [(ICON_SMALL, 16.), (ICON_BIG, 32.)] {
            let side = (size * window.scale_factor()).round() as i32;
            match LoadImageW(Some(module.into()), PCWSTR(resource as *const u16), IMAGE_ICON, side, side, LR_SHARED) {
                Ok(handle) => {
                    let which = Some(WPARAM(kind as usize));
                    if SendMessageW(hwnd, WM_GETICON, which, None).0 != handle.0 as isize {
                        SendMessageW(hwnd, WM_SETICON, which, Some(LPARAM(handle.0 as isize)));
                    }
                }
                Err(error) => log::warn!("Could not load app icon: {error}"),
            }
        }
    }
}

#[cfg(not(windows))]
pub fn set_app_icon(_window: &gpui::Window, _icon: crate::model::AppIcon) {}

/// Tell Windows whether the window is dark. This picks the dark or light Mica tint and title
/// bar. gpui sets it from the *system* theme; Komando's App Theme can differ from that.
#[cfg(windows)]
pub fn set_window_dark_mode(window: &gpui::Window, dark: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};

    // gpui's Window has its own `window_handle()` (returning AnyWindowHandle); call the
    // raw-window-handle trait method explicitly.
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    if let RawWindowHandle::Win32(win32) = handle.as_raw() {
        let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
        let value: i32 = dark as i32; // Win32 BOOL
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &value as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
pub fn set_window_dark_mode(_window: &gpui::Window, _dark: bool) {}

/// The color (0xRRGGBB) the native caption takes when it can't stay Mica's.
#[cfg(windows)]
static CAPTION_CANVAS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Match the native caption to the app (`canvas`, 0xRRGGBB). With Mica (`backdrop`) the
/// caption keeps Windows' default, which is Mica, unless "Show accent color on title bars" is
/// on: then Windows fills the caption strip with a solid color, the accent unless told
/// otherwise, behind Komando's translucent title bar, so it takes `canvas` instead.
#[cfg(windows)]
pub fn set_native_caption_color(window: &gpui::Window, canvas: u32, backdrop: bool) {
    CAPTION_CANVAS.store(canvas, std::sync::atomic::Ordering::Relaxed);
    if let Some(handle) = window_handle(window) {
        apply_caption_color(windows::Win32::Foundation::HWND(handle as *mut _), backdrop);
    }
}

#[cfg(not(windows))]
pub fn set_native_caption_color(_window: &gpui::Window, _canvas: u32, _backdrop: bool) {}

#[cfg(windows)]
fn apply_caption_color(hwnd: windows::Win32::Foundation::HWND, backdrop: bool) {
    use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT};

    let canvas = CAPTION_CANVAS.load(std::sync::atomic::Ordering::Relaxed);
    let caption = (!backdrop || accent_on_title_bars()).then_some(canvas);
    set_dwm_color_hwnd(hwnd, DWMWA_CAPTION_COLOR, caption, DWMWA_COLOR_DEFAULT);
}

/// Whether "Show accent color on title bars and window borders" is on in Windows' settings.
#[cfg(windows)]
fn accent_on_title_bars() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut value = 0u32;
    let mut bytes = std::mem::size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\DWM"),
            w!("ColorPrevalence"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    read.is_ok() && value != 0
}

/// Let DWM draw the hairline along the actual window shape, including the rounded corners.
#[cfg(windows)]
pub fn set_native_border_color(window: &gpui::Window, border: Option<u32>) {
    use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE};

    set_dwm_color(window, DWMWA_BORDER_COLOR, border, DWMWA_COLOR_NONE);
}

#[cfg(windows)]
fn set_dwm_color(
    window: &gpui::Window,
    attribute: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE,
    rgb: Option<u32>,
    fallback: u32,
) {
    let Some(handle) = window_handle(window) else { return };
    set_dwm_color_hwnd(windows::Win32::Foundation::HWND(handle as *mut _), attribute, rgb, fallback);
}

#[cfg(windows)]
fn set_dwm_color_hwnd(
    hwnd: windows::Win32::Foundation::HWND,
    attribute: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE,
    rgb: Option<u32>,
    fallback: u32,
) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    // COLORREF is 0x00bbggrr.
    let value = COLORREF(rgb.map_or(fallback, |rgb| {
        ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
    }));
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            attribute,
            &value as *const COLORREF as *const core::ffi::c_void,
            std::mem::size_of::<COLORREF>() as u32,
        );
    }
}

/// The window's Win32 handle, as a number so it can go to another thread (see
/// `crate::elevate::open_shell_elevated`).
#[cfg(windows)]
pub fn window_handle(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

/// Linux dev builds have no Win32 window.
#[cfg(not(windows))]
pub fn window_handle(_window: &gpui::Window) -> Option<isize> { None }

/// Where the pointer is relative to the window's client area, in the window's logical
/// pixels, even while it is outside the window (gpui only reports it inside). `None` where
/// the platform can't say.
#[cfg(windows)]
pub fn pointer_in_window(window: &gpui::Window) -> Option<(f32, f32)> {
    use windows::Win32::{Foundation::{HWND, POINT}, Graphics::Gdi::ScreenToClient, UI::WindowsAndMessaging::GetCursorPos};

    let hwnd = HWND(window_handle(window)? as *mut _);
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point).ok()?;
        ScreenToClient(hwnd, &mut point).ok().ok()?;
    }
    let scale = window.scale_factor();
    Some((point.x as f32 / scale, point.y as f32 / scale))
}

#[cfg(not(windows))]
pub fn pointer_in_window(_window: &gpui::Window) -> Option<(f32, f32)> { None }

/// Configure DWM directly: gpui 0.3.12's Mica path has a version probe with an
/// uninitialised structure size, and its Opaque path never clears SYSTEMBACKDROP_TYPE.
/// Return whether the backdrop was enabled, so failed native calls keep our UI opaque.
#[cfg(windows)]
pub fn set_backdrop(window: &gpui::Window, on: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_NONE,
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    };
    use windows::Win32::UI::Controls::MARGINS;

    let Ok(handle) = HasWindowHandle::window_handle(window) else { return false };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else { return false };
    let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
    frame::install(hwnd);
    let configure = |enabled| -> windows::core::Result<()> {
        let backdrop = if enabled { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
        let m = if enabled { -1 } else { 0 };
        let margins = MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m };
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&backdrop) as u32,
            )?;
            DwmExtendFrameIntoClientArea(hwnd, &margins)
        }
    };
    let enabled = match configure(on) {
        Ok(()) => on,
        Err(error) => {
            log::warn!("Could not configure Windows backdrop: {error}");
            // Best effort rollback if extending the frame failed after enabling Mica.
            let _ = configure(false);
            false
        }
    };
    set_native_caption(hwnd, !enabled);
    enabled
}

/// Give the window a native caption, or take it away.
///
/// Windows adds `WS_CAPTION` to every overlapped window, so DWM lays out its own minimise,
/// maximise and close buttons at the top right even though gpui hides the title bar. With
/// the frame extended over the whole window for Mica, DWM paints them there, beneath
/// Komando's translucent title bar, and they show through next to our own buttons. Without
/// a caption there is nothing for DWM to draw. Hit testing (dragging, snap layouts on the
/// maximise button, closing) comes from `WM_NCHITTEST` and the system menu, which stay.
#[cfg(windows)]
fn set_native_caption(hwnd: windows::Win32::Foundation::HWND, caption: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_CAPTION,
    };

    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let wanted = if caption { style | WS_CAPTION.0 as isize } else { style & !(WS_CAPTION.0 as isize) };
        if wanted == style {
            return;
        }
        SetWindowLongPtrW(hwnd, GWL_STYLE, wanted);
        // The frame is cached until it is told to recalculate.
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
        if let Err(error) = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags) {
            log::warn!("Could not update the window frame: {error}");
        }
    }
}

#[cfg(not(windows))]
pub fn set_backdrop(_window: &gpui::Window, _on: bool) -> bool { false }

/// Mica is a Windows 11 feature; on Linux and macOS the window stays opaque.
pub const SUPPORTS_BACKDROP: bool = cfg!(windows);

#[cfg(windows)]
pub mod crash;
#[cfg(windows)]
mod frame;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod notifications;
#[cfg(windows)]
pub use notifications::Notifications;
#[cfg(windows)]
pub mod instance;
#[cfg(unix)]
#[path = "platform/instance_unix.rs"]
pub mod instance;
#[cfg(windows)]
pub use tray::Tray;
