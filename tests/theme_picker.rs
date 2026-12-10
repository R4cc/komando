//! Opt-in native coverage for the production dropdown, including its real menu events.
#![cfg(windows)]

use std::sync::{Arc, Mutex};
use gpui::{App, AppContext, Bounds, Render, WindowBounds, WindowOptions, div, px, size, prelude::*};
use komando::theme::{AppPalette, DEFAULT_THEME};
use windows::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

/// What the dropdown reported: the entries it previewed, the one picked, and whether it closed.
#[derive(Default)]
struct Report {
    previewed: Vec<Option<&'static str>>,
    selected: Option<&'static str>,
    closed: bool,
}

struct Picker {
    report: Arc<Mutex<Report>>,
}

impl Render for Picker {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let p = AppPalette::dark();
        let (previewed, selected, closed) = (self.report.clone(), self.report.clone(), self.report.clone());
        div().size_full().bg(p.canvas).p(px(20.)).child(
            div().w(px(420.)).child(komando::ui::theme_picker::dropdown(
                true, komando::theme::theme(true, DEFAULT_THEME), p,
                komando::ui::theme_picker::Handlers {
                    preview: Box::new(move |id, _, _| previewed.lock().unwrap().previewed.push(id)),
                    select: Box::new(move |id, _, _| selected.lock().unwrap().selected = Some(id)),
                    closed: Box::new(move |_, _| closed.lock().unwrap().closed = true),
                },
            )),
        )
    }
}

#[test]
#[ignore = "opens a native window; set KOMANDO_TEST_DISPLAY to the display to test"]
fn dropdown_renders_opens_previews_and_selects_a_named_theme_by_keyboard() {
    let display_index: usize = std::env::var("KOMANDO_TEST_DISPLAY").expect("KOMANDO_TEST_DISPLAY").parse().unwrap();
    let result = Arc::new(Mutex::new(Report::default()));
    let report = result.clone();
    gpui_platform::application().with_assets(gpui_kit_assets::AllAssets).run(move |cx: &mut App| {
        komando::init(cx);
        let fonts = cx.text_system().all_font_names();
        // Every theme shares these fonts (see `komando::theme`). The UI font is the platform's
        // (`.SystemUIFont`) or, on Linux, a family settled to one that is installed.
        let sans = komando::theme::ui_font::ui_font();
        assert!(sans == ".SystemUIFont" || fonts.iter().any(|name| name == sans), "UI font {sans} must be installed");
        for mono in [komando::theme::MONO_FONT, komando::theme::TERMINAL_FONT] {
            assert!(fonts.iter().any(|name| name == mono), "monospace font {mono} must be bundled");
            let font = cx.text_system().resolve_font(&gpui::font(mono));
            let a = cx.text_system().advance(font, px(14.), 'i').unwrap().width;
            let b = cx.text_system().advance(font, px(14.), 'W').unwrap().width;
            assert!((f32::from(a - b)).abs() < 0.01, "{mono} must be fixed width");
        }
        gpui_component::Theme::update(cx, |theme| AppPalette::dark().apply_components(theme));
        let display = cx.displays().into_iter().nth(display_index).expect("test display");
        let bounds = Bounds::centered(Some(display.id()), size(px(600.), px(600.)), cx);
        cx.open_window(WindowOptions {
            display_id: Some(display.id()), window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions { appears_transparent: true, ..Default::default() }),
            ..Default::default()
        }, |window, cx| {
            let picker = cx.new(|_| Picker { report });
            let hwnd = komando::platform::window_handle(window).unwrap();
            unsafe { let _ = ShowWindow(HWND(hwnd as *mut _), SW_SHOW); }
            let scale = window.scale_factor();
            window.on_next_frame(move |_, cx| {
                cx.spawn(async move |cx| {
                    cx.background_executor().spawn(async move {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        unsafe {
                            let hwnd = HWND(hwnd as *mut _);
                            let x = (50. * scale) as i32;
                            let y = (35. * scale) as i32;
                            let point = LPARAM(((y << 16) | x) as isize);
                            SendMessageW(hwnd, WM_MOUSEMOVE, None, Some(point));
                            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(point));
                            SendMessageW(hwnd, WM_LBUTTONUP, None, Some(point));
                            std::thread::sleep(std::time::Duration::from_millis(250));
                            for key in [0x28, 0x28, 0x28, 0x0d] {
                                PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(key), LPARAM(0)).unwrap();
                                PostMessageW(Some(hwnd), WM_KEYUP, WPARAM(key), LPARAM(0)).unwrap();
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }).await;
                    cx.update(|cx| cx.quit());
                }).detach();
            });
            cx.new(|cx| gpui_component::Root::new(picker, window, cx))
        }).unwrap();
        cx.activate(true);
    });
    let result = result.lock().unwrap();
    assert_eq!(result.selected, Some("noctua"));
    // Each arrow key showed the entry it reached, the last of them the one picked.
    assert_eq!(result.previewed.last(), Some(&Some("noctua")), "{:?}", result.previewed);
    assert!(result.previewed.len() >= 3, "{:?}", result.previewed);
    assert!(result.closed);
}
