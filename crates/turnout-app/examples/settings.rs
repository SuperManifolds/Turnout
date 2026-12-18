//! The settings pages in a window with a fake backend, for driver screenshots:
//!
//! ```sh
//! printf 'click label:Graphics card\nscreenshot /tmp/turnout/settings-gpu.png\nquit\n' \
//!   | GPUI_KIT_DRIVER=stdin cargo run -p turnout-app --example settings --features test-support,driver
//! ```

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Selectable, h_flex, v_flex};
use gpui_kit::{
    AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBounds, WindowOptions, div, px, size,
};
use turnout_app::ui::settings::fake::{FakeSettings, sample_settings};
use turnout_app::ui::settings::{SettingsCategory, SettingsPages};

const WIDTH: f32 = 860.0;
const HEIGHT: f32 = 640.0;
const NAV_WIDTH: f32 = 230.0;
const PADDING: f32 = 16.0;

struct SettingsWindow {
    pages: Entity<SettingsPages>,
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.pages.read(cx).category();
        let theme = cx.theme();
        let navigation = v_flex()
            .w(px(NAV_WIDTH))
            .h_full()
            .p(px(PADDING / 2.0))
            .gap_1()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .children(
                SettingsCategory::ALL
                    .iter()
                    .enumerate()
                    .map(|(index, &category)| {
                        Button::new(("settings-category", index))
                            .icon(category.icon())
                            .label(category.title())
                            .ghost()
                            .w_full()
                            .selected(category == selected)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages
                                    .update(cx, |pages, cx| pages.set_category(category, cx));
                                cx.notify();
                            }))
                    }),
            );
        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(navigation)
            .child(
                div()
                    .id("settings-page")
                    .flex_1()
                    .h_full()
                    .p(px(PADDING))
                    .overflow_y_scroll()
                    .child(self.pages.clone()),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(WIDTH), px(HEIGHT)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                let backend = Rc::new(FakeSettings::new(sample_settings()));
                let pages = cx.new(|cx| SettingsPages::new(backend, window, cx));
                cx.new(|_| SettingsWindow { pages })
            })
            .detach();
        });
}
