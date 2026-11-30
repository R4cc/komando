//! Settings → About: the version, the source code, the data folder and the usage ping.

use super::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

impl Workspace {
    pub(super) fn settings_about(&self, p: AppPalette, cx: &mut Context<Self>) -> AnyElement {
        let data_dir = self.data_dir.clone();
        let path: SharedString = self.data_dir.display().to_string().into();
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    // Use the same scale-aware, antialiased edge treatment as theme artwork.
                    .child(
                        div()
                            .size(px(72.))
                            .child(logo(self.settings.app_icon).element(72.)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(wordmark(24., p.text))
                            .child(div().text_size(px(13.)).text_color(p.text_muted).child(format!("Version {VERSION}"))),
                    ),
            )
            .child(group(
                p,
                vec![
                    // Where the code, issues and releases are (the repository updates come from).
                    setting_row(
                        p,
                        "Source code",
                        &format!("github.com/{}", crate::update::REPO),
                        icon_text_button("open-repo", "external-link", "Open on GitHub", ButtonKind::Secondary, p)
                            .flex_shrink_0()
                            .on_click(|_: &ClickEvent, _, cx| cx.open_url(&format!("https://github.com/{}", crate::update::REPO)))
                            .into_any_element(),
                    ),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(24.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child("Data folder"))
                                // A path: monospace, on one line, cut off at the end rather than wrapped.
                                .child(
                                    div()
                                        .id("data-path")
                                        .font_family(p.mono_family)
                                        .text_size(px(12.))
                                        .text_color(p.text_muted)
                                        .truncate()
                                        .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                                        .child(self.data_dir.display().to_string()),
                                ),
                        )
                        .child(
                            button("open-data", "Open folder", ButtonKind::Secondary, p)
                                .flex_shrink_0()
                                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_with_system(&data_dir))),
                        )
                        .into_any_element(),
                    setting_row(
                        p,
                        super::super::onboarding::USAGE_PING_LABEL,
                        &format!("{} {}", super::super::onboarding::USAGE_PING_HINT, super::super::onboarding::USAGE_PING_LEFT_OUT),
                        Self::setting_switch(
                            "usage-ping",
                            super::super::onboarding::USAGE_PING_LABEL,
                            self.settings.usage_ping,
                            p,
                            cx,
                            |s, on| s.usage_ping = on,
                            Self::save_settings_and_notify,
                        ),
                    ),
                    setting_row(
                        p,
                        "Welcome tour",
                        "",
                        button("replay-tour", "Show again", ButtonKind::Secondary, p)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.start_tour(window, cx)))
                            .into_any_element(),
                    ),
                ],
            ))
            .child(self.render_updates(p, cx))
            .into_any_element()
    }
}
