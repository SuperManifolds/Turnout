//! The About window: what Turnout is, its version, credits and licence. The
//! app menu's About Turnout and the Help menu open it.

use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Task, Window, div, px, size,
};

use super::Kind;
use crate::theme;
use crate::ui::help::About;

const WIDTH: f32 = 440.0;
const HEIGHT: f32 = 384.0;
const PADDING: f32 = 24.0;

/// Brings the About window forward, or opens it.
pub fn show(cx: &mut App) {
    super::show(Kind::About, cx, open, opened);
}

fn open(cx: &mut App) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<AboutWindow>)>> {
    theme::open_window(
        "About Turnout",
        size(px(WIDTH), px(HEIGHT)),
        size(px(WIDTH), px(HEIGHT)),
        cx,
        |window, cx| cx.new(|cx| AboutWindow::new(window, cx)),
    )
}

fn opened(result: gpui_kit::Result<()>, _: &mut App) {
    if let Err(error) = result {
        tracing::error!("the About window failed to open: {error:#}");
    }
}

/// The About window's root view.
pub struct AboutWindow {
    _appearance: gpui_kit::Subscription,
}

impl AboutWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.observe_window_appearance(window, |_, window, cx| {
            theme::follow_appearance(window, cx);
        });
        Self {
            _appearance: appearance,
        }
    }
}

impl Render for AboutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("about-window")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .children(theme::title_bar(window))
            .child(
                div()
                    .id("about-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(PADDING))
                    .child(About),
            )
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::testing;

    #[gpui_kit::test]
    fn about_opens_one_window_with_the_version(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(|cx| {
            show(cx);
            show(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        let handle = cx.windows()[0];
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("about-turnout").is_some());
            let source = window.find("about-source");
            assert!(source.visible());
            assert!(source.bounds().bottom() <= window.viewport_size().height);
        })
        .expect("the About window is open");
    }
}
