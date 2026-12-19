//! The settings window: a list of pages on the left, the selected page on the
//! right. Pages come from `ui::settings`.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Context, Entity, FontWeight, Global,
    InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, px, size,
};

use super::Kind;
use crate::ui::settings::{self, SettingsCategory, SettingsPage, SettingsPages};
use crate::ui::style;
use crate::{backend, theme, updater};

const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 560.0;
const MIN_WIDTH: f32 = 560.0;
const MIN_HEIGHT: f32 = 420.0;
const PADDING: f32 = style::SPACE_2XL;
const TITLE: &str = "Settings";

/// The page the settings window shows. App-wide, so the menu can pick a page
/// whether or not the window is open.
#[derive(Default)]
struct SelectedCategory(SettingsCategory);

impl Global for SelectedCategory {}

/// Shows the settings window on `category`, opening it if needed.
pub fn show(category: SettingsCategory, cx: &mut App) {
    select(category, cx);
    super::show(Kind::Settings, cx, open, opened);
}

fn select(category: SettingsCategory, cx: &mut App) {
    cx.set_global(SelectedCategory(category));
}

/// The page the window shows.
pub fn selected(cx: &App) -> SettingsCategory {
    cx.try_global::<SelectedCategory>()
        .map_or(SettingsCategory::General, |selected| selected.0)
}

fn open(cx: &mut App) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<SettingsWindow>)>> {
    let options = super::options(
        size(px(WIDTH), px(HEIGHT)),
        size(px(MIN_WIDTH), px(MIN_HEIGHT)),
        cx,
    );
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    })
}

fn opened(result: gpui_kit::Result<()>, _: &mut App) {
    if let Err(error) = result {
        tracing::error!("the settings window failed to open: {error:#}");
    }
}

/// The settings window's root view.
pub struct SettingsWindow {
    /// The pages, when the tile servers run. Without them the window shows
    /// each page's title.
    pages: Option<Entity<SettingsPages>>,
    /// The navigation's search field.
    search: Entity<InputState>,
    _subscriptions: [Subscription; 3],
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.observe_window_appearance(window, |_, window, cx| {
            theme::follow_appearance(window, cx);
        });
        let pages = open_pages(window, cx);
        let selection = cx.observe_global::<SelectedCategory>(|this: &mut Self, cx| {
            let category = selected(cx);
            if let Some(pages) = &this.pages {
                pages.update(cx, |pages, cx| pages.set_category(category, cx));
            }
            cx.notify();
        });
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(settings::SEARCH_PLACEHOLDER));
        let searching = cx.subscribe(&search, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value();
                if !selected(cx).matches(&query)
                    && let Some(category) = SettingsCategory::ALL
                        .into_iter()
                        .find(|c| c.matches(&query))
                {
                    select(category, cx);
                }
                cx.notify();
            }
        });
        Self {
            pages,
            search,
            _subscriptions: [appearance, selection, searching],
        }
    }

    fn page(&self, selected: SettingsCategory) -> AnyElement {
        match &self.pages {
            Some(pages) => pages.clone().into_any_element(),
            None => SettingsPage(selected).into_any_element(),
        }
    }
}

/// The settings pages over the running servers, on the selected page, with the
/// updater's section on the Updates page.
fn open_pages(
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> Option<Entity<SettingsPages>> {
    let settings = backend::settings_backend(cx)?;
    let category = selected(cx);
    let pages = cx.new(|cx| {
        let mut pages = SettingsPages::new(settings, window, cx);
        pages.set_category(category, cx);
        pages
    });
    if let Some(updater) = updater::global(cx) {
        let section: Entity<updater::UpdateSettings> = updater::settings_section(&updater, cx);
        pages.update(cx, |pages, cx| {
            pages.set_updates_section(section.into(), cx);
        });
    }
    Some(pages)
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().to_string();
        let theme = cx.theme();
        let selected = selected(cx);
        let (navigation, empty) = settings::navigation(
            selected,
            Input::new(&self.search)
                .id(settings::SEARCH_ID)
                .aria_label(settings::SEARCH_PLACEHOLDER)
                .prefix(Icon::new(IconName::Search).text_color(style::muted_text(cx)))
                .small(),
            &query,
            |category, _, cx| select(category, cx),
            cx,
        );
        let content = v_flex()
            .id("settings-window")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(px(style::TEXT_BODY))
            .child(
                TitleBar::new().child(
                    div()
                        .text_size(px(style::TEXT_BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(TITLE),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(navigation)
                    .child(
                        div()
                            .id("settings-page")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .p(px(PADDING))
                            .overflow_y_scroll()
                            .child(empty.unwrap_or_else(|| self.page(selected))),
                    ),
            );
        super::frame(content)
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::testing;

    fn map_data_window(cx: &mut TestAppContext) -> gpui_kit::WindowHandle<gpui_kit::base::Root> {
        use gpui_kit::base::Root;
        use settings::fake::{FakeSettings, sample_settings};
        testing::init_app(cx);
        let handle = cx.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let host = cx.new(|cx| {
                let mut host = SettingsWindow::new(window, cx);
                let backend = std::rc::Rc::new(FakeSettings::new(sample_settings()));
                host.pages = Some(cx.new(|cx| SettingsPages::new(backend, window, cx)));
                host
            });
            Root::new(host, window, cx)
        });
        cx.run_until_parked();
        cx.update(|cx| select(SettingsCategory::MapData, cx));
        cx.run_until_parked();
        handle
    }

    #[gpui_kit::test]
    fn manual_keys_scroll_into_view(cx: &mut TestAppContext) {
        let handle = map_data_window(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.scroll(
                "orm-base-url",
                gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-HEIGHT))),
                cx,
            );
            let field = window.find("apple-satellite-version").bounds();
            assert!(
                field.bottom() <= px(HEIGHT) && field.top() > px(0.),
                "{field:?}"
            );
        })
        .expect("window open");
    }

    #[gpui_kit::test]
    fn search_opens_the_matching_page(cx: &mut TestAppContext) {
        let handle = map_data_window(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(settings::SEARCH_ID, cx);
            window.input("crash", cx);
        })
        .expect("window open");
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| selected(cx)), SettingsCategory::Privacy);
    }

    #[gpui_kit::test]
    fn minimum_width_keeps_the_general_controls_inside_the_page(cx: &mut TestAppContext) {
        use gpui_kit::base::Root;
        use settings::fake::{FakeSettings, sample_settings};
        testing::init_app(cx);
        let handle = cx.open_window(size(px(MIN_WIDTH), px(MIN_HEIGHT)), |window, cx| {
            let host = cx.new(|cx| {
                let mut host = SettingsWindow::new(window, cx);
                let backend = std::rc::Rc::new(FakeSettings::new(sample_settings()));
                host.pages = Some(cx.new(|cx| SettingsPages::new(backend, window, cx)));
                host
            });
            Root::new(host, window, cx)
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in ["map-theme", "keep-running"] {
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.left() >= px(settings::NAVIGATION_WIDTH),
                    "{id}: {bounds:?}"
                );
                assert!(
                    bounds.right() <= px(MIN_WIDTH - PADDING),
                    "{id}: {bounds:?}"
                );
            }
        })
        .expect("open window");
    }

    #[gpui_kit::test]
    fn the_navigation_lists_every_category_and_switches_pages(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(|cx| show(SettingsCategory::General, cx));
        cx.run_until_parked();
        let handle = cx.windows()[0];
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for index in 0..SettingsCategory::ALL.len() {
                assert!(window.try_find((settings::CATEGORY_ID, index)).is_some());
            }
            window.click((settings::CATEGORY_ID, SettingsCategory::ALL.len() - 1), cx);
        })
        .expect("the settings window is open");
        assert_eq!(cx.update(|cx| selected(cx)), SettingsCategory::Privacy);
    }
}
