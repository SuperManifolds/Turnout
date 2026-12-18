//! The settings window: a list of pages on the left, the selected page on the
//! right. Pages come from `ui::settings`.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Selectable, TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Context, Entity, FontWeight, Global,
    InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, px, size,
};

use super::Kind;
use crate::ui::settings::{SettingsCategory, SettingsPage, SettingsPages};
use crate::{backend, theme, updater};

const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 560.0;
const MIN_WIDTH: f32 = 560.0;
const MIN_HEIGHT: f32 = 420.0;
const NAV_WIDTH: f32 = 230.0;
const PADDING: f32 = 16.0;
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
    /// each page's title and the help page.
    pages: Option<Entity<SettingsPages>>,
    _subscriptions: [Subscription; 2],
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
        Self {
            pages,
            _subscriptions: [appearance, selection],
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
        let theme = cx.theme();
        let selected = selected(cx);
        let content = v_flex()
            .id("settings-window")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(
                TitleBar::new().child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(TITLE),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(navigation(selected, cx))
                    .child(
                        div()
                            .id("settings-page")
                            .flex_1()
                            .h_full()
                            .p(px(PADDING))
                            .overflow_y_scroll()
                            .child(self.page(selected)),
                    ),
            );
        super::frame(content)
    }
}

fn navigation(selected: SettingsCategory, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .id("settings-navigation")
        .w(px(NAV_WIDTH))
        .h_full()
        .flex_shrink_0()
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
                        .on_click(move |_, _, cx| select(category, cx))
                }),
        )
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::testing;

    #[gpui_kit::test]
    fn the_navigation_lists_every_category_and_switches_pages(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(|cx| show(SettingsCategory::General, cx));
        cx.run_until_parked();
        let handle = cx.windows()[0];
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for index in 0..SettingsCategory::ALL.len() {
                assert!(window.try_find(("settings-category", index)).is_some());
            }
            window.click(("settings-category", SettingsCategory::ALL.len() - 1), cx);
        })
        .expect("the settings window is open");
        assert_eq!(cx.update(|cx| selected(cx)), SettingsCategory::Privacy);
    }
}
