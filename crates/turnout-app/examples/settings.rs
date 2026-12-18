//! The settings pages in a window with a fake backend, for running and
//! screenshots:
//!
//! - `cargo run -p turnout-app --example settings --features test-support`
//!   opens the window.
//! - `-- screens <dir>` opens none: it draws every page and the About window
//!   offscreen, light and dark, into `<dir>`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::{
    AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, WindowBounds, WindowOptions, div, px,
    size,
};
use turnout_app::screens;
use turnout_app::ui::help::About;
use turnout_app::ui::settings::fake::{FakeSettings, sample_settings};
use turnout_app::ui::settings::{self, SettingsCategory, SettingsPages};
use turnout_app::ui::style;

const WIDTH: f32 = 860.0;
const HEIGHT: f32 = 640.0;
const ABOUT_SIZE: (f32, f32) = (440.0, 300.0);
const PADDING: f32 = style::SPACE_2XL;
const SCREENS_ARG: &str = "screens";

struct SettingsWindow {
    pages: Entity<SettingsPages>,
    search: Entity<InputState>,
    _searching: Subscription,
}

impl SettingsWindow {
    fn new(category: SettingsCategory, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = Rc::new(FakeSettings::new(sample_settings()));
        let pages = cx.new(|cx| {
            let mut pages = SettingsPages::new(backend, window, cx);
            let updates = cx.new(|_| settings::updates::ExampleUpdates {
                enabled: true,
                checked: false,
            });
            pages.set_updates_section(updates.into(), cx);
            pages.set_category(category, cx);
            pages
        });
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(settings::SEARCH_PLACEHOLDER));
        let searching = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            pages,
            search,
            _searching: searching,
        }
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.pages.read(cx).category();
        let query = self.search.read(cx).value().to_string();
        let this = cx.entity();
        let search = Input::new(&self.search)
            .id(settings::SEARCH_ID)
            .prefix(Icon::new(IconName::Search).text_color(style::muted_text(cx)))
            .small();
        let (navigation, empty) = settings::navigation(
            selected,
            search,
            &query,
            move |category, _, cx| {
                this.update(cx, |this, cx| {
                    this.pages
                        .update(cx, |pages, cx| pages.set_category(category, cx));
                    cx.notify();
                });
            },
            cx,
        );
        let theme = cx.theme();
        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(px(style::TEXT_BODY))
            .child(navigation)
            .child(
                div()
                    .id("settings-page")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .p(px(PADDING))
                    .overflow_y_scroll()
                    .child(empty.unwrap_or_else(|| self.pages.clone().into_any_element())),
            )
    }
}

/// The About window's content.
struct AboutWindow;

impl Render for AboutWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .px(px(PADDING))
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(px(style::TEXT_BODY))
            .child(About)
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(SCREENS_ARG) {
        let dir = args
            .next()
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        take_screens(&dir);
        return;
    }
    gpui_kit::application()
        .with_assets(turnout_app::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            turnout_app::theme::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(WIDTH), px(HEIGHT)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| SettingsWindow::new(SettingsCategory::General, window, cx))
            })
            .detach();
        });
}

/// Every settings page and the About window, light and dark, into `dir`.
fn take_screens(dir: &Path) {
    std::fs::create_dir_all(dir).expect("the screens folder can be made");
    for (mode, suffix) in screens::MODES {
        for category in SettingsCategory::ALL {
            let name = category.title().to_lowercase().replace(' ', "-");
            let path = dir.join(format!("settings-{name}-{suffix}.png"));
            screens::capture(
                mode,
                (WIDTH, HEIGHT),
                &path,
                |_| {},
                move |window, cx| SettingsWindow::new(category, window, cx),
                |_, _| {},
            );
            println!("{}", path.display());
        }
        let path = dir.join(format!("about-{suffix}.png"));
        screens::capture(
            mode,
            ABOUT_SIZE,
            &path,
            |_| {},
            |_, _| AboutWindow,
            |_, _| {},
        );
        println!("{}", path.display());
    }
}
