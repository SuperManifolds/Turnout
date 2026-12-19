//! The notice shown instead of the app when a Tauri build of Turnout still
//! holds the tile ports. Closing it, or Quit, ends this process.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, TaskExt, TestSupportExt, Window, div, px, size,
};

use crate::instance::LEGACY_MESSAGE;
use crate::theme;

const WIDTH: f32 = 460.0;
const HEIGHT: f32 = 260.0;
const PADDING: f32 = 24.0;
const ICON_SIZE: f32 = 28.0;
const NEXT_STEP: &str = "Then open Turnout again.";
const QUIT_LABEL: &str = "Quit";

/// Opens the notice.
pub fn show(cx: &mut App) {
    theme::open_window(
        "Turnout",
        size(px(WIDTH), px(HEIGHT)),
        size(px(WIDTH), px(HEIGHT)),
        cx,
        |_, cx| cx.new(|_| LegacyNotice),
    )
    .detach_and_log_err(cx);
}

struct LegacyNotice;

impl Render for LegacyNotice {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("legacy-notice")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .children(theme::title_bar(window))
            .child(
                v_flex()
                    .flex_1()
                    .p(px(PADDING))
                    .gap_4()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size(px(ICON_SIZE))
                                    .text_color(theme.warning),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("legacy-message")
                                            .test_support()
                                            .aria_label(LEGACY_MESSAGE)
                                            .child(LEGACY_MESSAGE),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child(NEXT_STEP),
                                    ),
                            ),
                    )
                    .child(
                        h_flex().justify_end().child(
                            Button::new("legacy-quit")
                                .label(QUIT_LABEL)
                                .primary()
                                .on_click(|_, _, cx| cx.quit()),
                        ),
                    ),
            )
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;

    #[gpui_kit::test]
    fn the_notice_tells_how_to_quit_the_old_turnout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(show);
        cx.run_until_parked();
        let handle = cx.windows()[0];
        #[cfg(target_os = "linux")]
        cx.simulate_window_decorations_change(
            handle,
            gpui::Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
        );
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("title-bar").visible());
            let quit = window.find("legacy-quit");
            assert!(quit.visible());
            assert!(quit.bounds().bottom() <= window.viewport_size().height);
            assert_eq!(
                quit.path()
                    .iter()
                    .filter(|id| **id == gpui_kit::ElementId::from("window-backdrop"))
                    .count(),
                1
            );
            assert_eq!(
                window.find("legacy-message").label(),
                Some("An older Turnout is still running. Quit it from its tray icon.")
            );
        })
        .expect("the notice is open");
    }
}
