//! A headless window for tests that need layout, focus or input.

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{AnyWindowHandle, App, Bounds, Context, Entity, Keystroke, Pixels, Render, Window, WindowBounds, WindowOptions};
use gpui::{KeyUpEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Point, prelude::*, px, size};

use crate::theme::{self, AppPalette, Appearance, TerminalPalette};

/// Build a view in a window `width` wide, draw it, run `test` on it, then quit.
pub(crate) fn in_window<V: Render>(
    width: f32,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    test: impl FnOnce(AnyWindowHandle, &Entity<V>, &mut App) + 'static,
) {
    let finished = Rc::new(Cell::new(false));
    let done = finished.clone();
    gpui_platform::headless().run(move |cx| {
        crate::init(cx);
        cx.set_global(Appearance {
            app: AppPalette::dark(),
            term: TerminalPalette::for_mode(true, "", theme::theme(true, "")),
            font_family: theme::TERMINAL_FONT.into(),
            font_size: 14.,
            font_weight: gpui::FontWeight::NORMAL,
            bold_font_weight: gpui::FontWeight::BOLD,
        });
        let bounds = Bounds { origin: Point::default(), size: size(px(width), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let mut made = None;
        let window = cx
            .open_window(options, |window, cx| {
                let view = cx.new(|cx| build(window, cx));
                made = Some(view.clone());
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })
            .unwrap();
        draw(window.into(), cx);
        test(window.into(), &made.unwrap(), cx);
        done.set(true);
        // Quit after the headless event loop starts; an earlier quit is reset on entry.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(10)).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(finished.get());
}

pub(crate) fn draw(window: AnyWindowHandle, cx: &mut App) {
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

pub(crate) fn press_key(window: AnyWindowHandle, key: &'static str, cx: &mut App) {
    let key = Keystroke::parse(key).unwrap();
    cx.update_window(window, |_, window, cx| {
        window.dispatch_keystroke(key.clone(), cx);
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke: key }), cx);
    })
    .unwrap();
    draw(window, cx);
}

/// Move the pointer to `position` and press the left button there, without letting go.
pub(crate) fn press_mouse(window: AnyWindowHandle, position: Point<Pixels>, cx: &mut App) {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }), cx);
        let press = MouseDownEvent { position, click_count: 1, ..Default::default() };
        window.dispatch_event(PlatformInput::MouseDown(press), cx);
    })
    .unwrap();
    draw(window, cx);
}

pub(crate) fn click(window: AnyWindowHandle, position: Point<Pixels>, cx: &mut App) {
    press_mouse(window, position, cx);
    cx.update_window(window, |_, window, cx| {
        let release = MouseUpEvent { position, click_count: 1, ..Default::default() };
        window.dispatch_event(PlatformInput::MouseUp(release), cx);
    })
    .unwrap();
    draw(window, cx);
}
