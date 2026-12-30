mod artwork;
pub mod box_drawing;
pub mod easing;
pub mod connect_route;
pub mod desktop_view;
pub mod file_browser;
pub mod minimap;
pub mod popup;
mod rows_in_view;
pub mod terminal_view;
pub mod transfers;
pub mod widgets;
pub mod theme_picker;
pub mod workspace;

/// `cx.subscribe_in`, with the callback always run in `window`. gpui's own runs it in the window
/// that last drew the subscriber, which for a view drawn in several windows (the Workspace draws
/// every Komando window) can be any of them. A window closed since drops the event, as gpui's
/// does once the subscriber's window is gone.
pub fn subscribe_in_window<V: 'static, E, Evt: 'static>(
    cx: &mut gpui::Context<V>,
    emitter: &gpui::Entity<E>,
    window: &gpui::Window,
    mut on_event: impl FnMut(&mut V, &gpui::Entity<E>, &Evt, &mut gpui::Window, &mut gpui::Context<V>) + 'static,
) -> gpui::Subscription
where
    E: 'static + gpui::EventEmitter<Evt>,
{
    let handle = window.window_handle();
    let view = cx.weak_entity();
    let app: &mut gpui::App = cx;
    app.subscribe(emitter, move |emitter, event: &Evt, cx| {
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |this, cx| on_event(this, &emitter, event, window, cx));
        });
    })
}
