//! The main window: title bar, sidebar, map and status bar.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, TitleBar, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div, px, size,
};

use super::Kind;
use crate::ui::settings::SettingsCategory;
use crate::ui::{get_started, notices, rail, sources};
use crate::{backend, theme, tray};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;
const MIN_WIDTH: f32 = 640.0;
const MIN_HEIGHT: f32 = 480.0;
const SIDEBAR_WIDTH: f32 = 320.0;
const SIDEBAR_PADDING: f32 = 16.0;
const SIDEBAR_GAP: f32 = 24.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;
const BAR_PADDING: f32 = 12.0;
const MAP_ICON_SIZE: f32 = 48.0;
const APP_NAME: &str = "Turnout";
const MAP_PLACEHOLDER: &str = "The map preview appears here.";

/// Brings the main window forward, or opens it. Idempotent.
pub fn show(cx: &mut App) {
    super::show(Kind::Main, cx, open, opened);
}

fn open(
    cx: &mut App,
) -> gpui_kit::Task<gpui_kit::Result<(gpui_kit::AnyWindowHandle, Entity<MainWindow>)>> {
    let options = super::options(
        size(px(WIDTH), px(HEIGHT)),
        size(px(MIN_WIDTH), px(MIN_HEIGHT)),
        cx,
    );
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| MainWindow::new(window, cx))
    })
}

/// Called with the result of every open. A failure leaves the servers and the
/// tray running, and the tray offers to try again.
pub fn opened(result: gpui_kit::Result<()>, cx: &mut App) {
    let failed = match result {
        Ok(()) => false,
        Err(error) => {
            tracing::error!("the main window failed to open: {error:#}");
            true
        }
    };
    tray::set_window_failed(failed, cx);
}

/// The open main window, if any.
#[cfg(all(test, feature = "test-support"))]
pub fn handle(cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    match super::slot(Kind::Main, cx) {
        super::Slot::Open(handle) => Some(handle),
        super::Slot::Closed | super::Slot::Opening => None,
    }
}

/// The main window's root view. It holds no state that has to survive a
/// close: models live in app-level globals.
pub struct MainWindow {
    menu_bar: Option<Entity<AppMenuBar>>,
    _appearance: Subscription,
}

impl MainWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.observe_window_appearance(window, |_, window, cx| {
            theme::follow_appearance(window, cx);
        });
        // macOS shows the menus in the system menu bar.
        let menu_bar = (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx));
        Self {
            menu_bar,
            _appearance: appearance,
        }
    }

    fn title_bar(&self, cx: &App) -> impl IntoElement {
        let leading = match &self.menu_bar {
            Some(menu_bar) => div().child(menu_bar.clone()),
            None => div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(APP_NAME),
        };
        TitleBar::new().child(leading).child(
            h_flex()
                .px(px(BAR_PADDING))
                .gap_1()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new("open-help")
                        .icon(IconName::BookOpen)
                        .small()
                        .ghost()
                        .tooltip("Help")
                        .on_click(|_, _, cx| {
                            super::settings::show(SettingsCategory::Help, cx);
                        }),
                )
                .child(
                    Button::new("open-settings")
                        .icon(IconName::Settings)
                        .small()
                        .ghost()
                        .tooltip("Settings")
                        .on_click(|_, _, cx| {
                            super::settings::show(SettingsCategory::General, cx);
                        }),
                )
                .text_color(cx.theme().foreground),
        )
    }
}

impl Render for MainWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let content = v_flex()
            .id("main-window")
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(self.title_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar(cx))
                    .child(map_area(cx)),
            )
            .child(status_bar(cx));
        super::frame(content)
    }
}

/// The sidebar: the first-run guide, or the rail overlay and map sources.
fn sidebar(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let sections = v_flex()
        .id("sidebar")
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_shrink_0()
        .p(px(SIDEBAR_PADDING))
        .gap(px(SIDEBAR_GAP))
        .overflow_y_scroll()
        .bg(theme.sidebar)
        .text_color(theme.sidebar_foreground)
        .border_r_1()
        .border_color(theme.sidebar_border);
    if get_started::is_active(cx) {
        return sections.child(get_started::GetStarted);
    }
    sections
        .child(notices::SidebarNotices)
        .child(rail::RailSection)
        .child(sources::SourcesSection)
}

/// The map area. `crate::map` (P5b) renders the map here.
fn map_area(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .id("map-area")
        .flex_1()
        .h_full()
        .items_center()
        .justify_center()
        .gap_2()
        .bg(theme.muted)
        .text_color(theme.muted_foreground)
        .child(Icon::new(IconName::Map).size(px(MAP_ICON_SIZE)))
        .child(div().text_sm().child(MAP_PLACEHOLDER))
}

fn status_bar(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .id("status-bar")
        .h(px(STATUS_BAR_HEIGHT))
        .flex_shrink_0()
        .px(px(BAR_PADDING))
        .justify_between()
        .text_xs()
        .bg(theme.status_bar)
        .text_color(theme.muted_foreground)
        .border_t_1()
        .border_color(theme.status_bar_border)
        .child(backend::status_line(cx))
        .child(format!("Turnout {}", crate::VERSION))
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui_kit::{QuitMode, TestAppContext};

    use super::*;
    use crate::{lifecycle, testing};

    #[gpui_kit::test]
    fn closing_the_main_window_keeps_the_app_running(cx: &mut TestAppContext) {
        let backend = testing::init_app(cx);
        cx.update(show);
        cx.run_until_parked();
        let main = cx.update(handle).expect("the main window opened");

        cx.update_window(main, |_, window, _| window.remove_window())
            .expect("the window was open");
        cx.run_until_parked();

        assert_eq!(cx.windows(), Vec::new());
        assert_eq!(lifecycle::QUIT_MODE, QuitMode::Explicit);
        assert!(!cx.update(|cx| lifecycle::is_quitting(cx)));
        assert_eq!(backend.stops(), 0, "the servers keep running");
        cx.update(show);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "the tray or a relaunch reopens it");
    }

    #[gpui_kit::test]
    fn show_opens_one_window_however_often_it_is_asked(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(|cx| {
            show(cx);
            show(cx);
        });
        cx.run_until_parked();
        cx.update(show);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui_kit::test]
    fn a_failed_open_offers_another_try_from_the_tray(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(|cx| {
            opened(Err(std::io::Error::other("no GPU adapter").into()), cx);
            assert_eq!(tray::show_label(cx), tray::RETRY_LABEL);
            opened(Ok(()), cx);
            assert_ne!(tray::show_label(cx), tray::RETRY_LABEL);
        });
    }
}
