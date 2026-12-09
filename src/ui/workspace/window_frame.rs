use gpui::{App, Canvas, Hsla, Window};
#[cfg(not(windows))]
use gpui::{BorderStyle, Styled, canvas, outline};

use crate::theme::{AppPalette, hex};

/// Whether the window has its frame: not while it fills the screen.
pub(super) fn visible(window: &Window) -> bool {
    !window.is_maximized() && !window.is_fullscreen()
}

/// A paint-only hairline frame so the title bar, resize edges, and sidebar still receive pointer input.
pub(super) fn render(palette: AppPalette, window: &mut Window, cx: &mut App) -> Option<Canvas<()>> {
    let visible = visible(window);
    // Keep the frame near silver, with a little warmth or coolness from the app canvas.
    let (silver, line_alpha) = if palette.dark { (0xdce0e5, 0.24) } else { (0x5e6470, 0.22) };
    let color = hex(silver).blend(Hsla {
        a: 0.10,
        ..palette.canvas
    });

    #[cfg(windows)]
    {
        // DWM needs an opaque color. Blend against the canvas to match the translucent stroke.
        let border = visible.then(|| {
            let canvas = Hsla {
                a: 1.,
                ..palette.canvas
            };
            crate::theme::packed(canvas.blend(color.opacity(line_alpha)))
        });
        let applied = window.use_state(cx, |_, _| std::cell::Cell::new(None));
        if applied.read(cx).replace(Some(border)) != Some(border) {
            window.defer(cx, move |window, _| {
                crate::platform::set_native_border_color(window, border)
            });
        }
    }

    // Windows draws the hairline natively, as the DWM border above.
    #[cfg(windows)]
    return None;

    #[cfg(not(windows))]
    {
        if !visible {
            return None;
        }
        let corners = gpui_component::window_corner_radii(window, cx);
        let stroke = color.opacity(line_alpha);
        Some(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    window.paint_quad(outline(bounds, stroke, BorderStyle::Solid).corner_radii(corners))
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}
