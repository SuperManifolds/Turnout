//! The main window: the title bar with the page tabs, the workspace panel
//! beside the map, and the status bar.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{
    Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle,
};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Styled, Subscription, Task, Window, WindowAppearance, div, px, size,
};

use turnout_app::map::TileMap;
use turnout_app::map::basemap::BaseMap;
use turnout_app::ui::help::{HelpMenu, ReportProblem};
use turnout_app::ui::rail::model::ORM_PORT;
use turnout_app::ui::rail::{self, NimbyChip};
use turnout_app::ui::settings::RestartTurnout;
use turnout_app::ui::sources::panel::SourcesEvent;
use turnout_app::ui::style::{self, ButtonRole};
use turnout_app::ui::workspace;
use turnout_core::web_mercator::LngLatBounds;

use super::Kind;
use crate::backend::Preview;
use crate::ui::settings::SettingsCategory;
use crate::ui::{get_started, notices, sources};
use crate::updater::{self, UpdateChip, UpdatePrompt};
use crate::{backend, theme, tray};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;
const MIN_WIDTH: f32 = 640.0;
const MIN_HEIGHT: f32 = 480.0;
const STATUS_DOT: f32 = style::STATUS_DOT;
const STATUS_DOT_GAP: f32 = style::SPACE_SM;
/// Where NIMBY Rails reaches the rail overlay, shown in the status bar.
const ORM_HOST: &str = "127.0.0.1";
const STATUS_BAR_HEIGHT: f32 = 26.0;
const BAR_PADDING: f32 = style::SPACE_LG;
const MENU_HEIGHT: f32 = 30.0;
/// Where the update prompt sits over the map, from the window's top right.
const PROMPT_TOP: f32 = 40.0;
const PROMPT_RIGHT: f32 = style::SPACE_XL;
const APP_NAME: &str = "Turnout";
const MAP_UNAVAILABLE_TITLE: &str = "The map preview isn't running";
const RESTART_LABEL: &str = "Restart Turnout";
const REPORT_LABEL: &str = "Report a problem";

/// Brings the main window forward, or opens it. Idempotent.
pub fn show(cx: &mut App) {
    super::show(Kind::Main, cx, open, opened);
}

fn open(
    cx: &mut App,
) -> gpui_kit::Task<gpui_kit::Result<(gpui_kit::AnyWindowHandle, Entity<MainWindow>)>> {
    theme::open_window(
        APP_NAME,
        size(px(WIDTH), px(HEIGHT)),
        size(px(MIN_WIDTH), px(MIN_HEIGHT)),
        cx,
        |window, cx| cx.new(|cx| MainWindow::new(window, cx)),
    )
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
    crate::lifecycle::main_opened(!failed, cx);
}

/// The open main window, if any.
pub fn open_handle(cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    match super::slot(Kind::Main, cx) {
        super::Slot::Open(handle) => Some(handle),
        super::Slot::Closed | super::Slot::Opening => None,
    }
}

/// Linux title bar and menu closes bypass the native should-close callback.
pub fn close(window: &mut Window, cx: &mut App) {
    if notices::first_close(window, cx) {
        window.remove_window();
    }
}

/// The main window's root view. It holds no state that has to survive a
/// close: models live in app-level globals, and the map reopens at the saved
/// view.
pub struct MainWindow {
    menu_bar: Option<Entity<AppMenuBar>>,
    /// The map, when the tile servers run.
    map: Option<Entity<TileMap>>,
    update_chip: Option<Entity<UpdateChip>>,
    update_prompt: Option<Entity<UpdatePrompt>>,
    /// Holds the extra drawable of a resize until it settles.
    resize_settle: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![
            cx.observe_window_appearance(window, |this, window, cx| {
                theme::follow_appearance(window, cx);
                this.sync_map(window, cx);
            }),
            // The ORM server keeps a renderer ready while the map can be used.
            cx.observe_window_activation(window, |_, window, cx| {
                backend::set_map_focused(window.is_window_active(), cx);
            }),
            cx.on_release(|_, cx| backend::set_map_focused(false, cx)),
            cx.observe_window_bounds(window, |this, _, cx| {
                this.resize_settle = Some(super::resizing(cx));
            }),
        ];
        // macOS shows the menus in the system menu bar.
        let menu_bar = (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx));
        notices::install_close_notice(window, cx);
        workspace::init(show, cx);
        let map = open_map(window, cx);
        backend::set_map_focused(window.is_window_active(), cx);
        if map.is_some() {
            subscriptions.extend(follow_preview(window, cx));
        }
        subscriptions.extend(follow_sources(cx));
        subscriptions.extend(follow_workspace(cx));
        let updater = updater::global(cx);
        let mut this = Self {
            menu_bar,
            map,
            update_chip: updater.as_ref().map(|u| updater::chip(u, cx)),
            update_prompt: updater.as_ref().map(|u| updater::prompt(u, cx)),
            resize_settle: None,
            _subscriptions: subscriptions,
        };
        this.sync_map(window, cx);
        this
    }

    /// Shows the servers' rail overlay and map sources on the map, over the
    /// base map in the chosen theme.
    fn sync_map(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(map), Some(preview)) = (&self.map, backend::preview(cx)) else {
            return;
        };
        let preview = preview.read(cx).clone();
        let base = BaseMap::for_theme(
            preview.dark(system_dark(window)),
            preview.orm().map(|orm| orm.port),
        );
        map.update(cx, |map, cx| {
            map.set_base(base, cx);
            map.set_orm(preview.orm(), cx);
            map.set_groups(preview.groups(), cx);
        });
    }

    fn on_sources_event(&mut self, event: &SourcesEvent, cx: &mut Context<Self>) {
        match event {
            SourcesEvent::ZoomTo([west, south, east, north]) => {
                let bounds = LngLatBounds {
                    west: *west,
                    south: *south,
                    east: *east,
                    north: *north,
                };
                if let Some(map) = &self.map {
                    map.update(cx, |map, cx| map.fit_bounds(bounds, cx));
                }
            }
            SourcesEvent::ZoomCity([lng, lat], zoom) => {
                if let Some(map) = &self.map {
                    let center = turnout_core::web_mercator::LngLat {
                        lng: *lng,
                        lat: *lat,
                    };
                    map.update(cx, |map, cx| map.fly_to(center, f64::from(*zoom), cx));
                }
            }
            SourcesEvent::OpenSettings => {
                super::settings::show(SettingsCategory::MapData, cx);
            }
            SourcesEvent::ReportProblem => cx.dispatch_action(&ReportProblem),
            SourcesEvent::Changed => {}
        }
    }

    fn title_bar(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let leading = match &self.menu_bar {
            Some(_) if workspace::compact(window) => div(),
            Some(menu_bar) => div().child(menu_bar.clone()),
            None => div()
                .text_size(px(style::TEXT_BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .child(APP_NAME),
        };
        let controls = workspace::page_controls(
            leading,
            h_flex()
                .flex_none()
                .px(px(BAR_PADDING))
                .gap_1()
                .items_center()
                .child(NimbyChip)
                .children(self.update_chip.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().flex_none().child(HelpMenu))
                .child(
                    Button::new("open-settings")
                        .icon(IconName::Settings)
                        .flex_shrink_0()
                        .small()
                        .ghost()
                        .tooltip("Settings")
                        .on_click(|_, _, cx| {
                            super::settings::show(SettingsCategory::General, cx);
                        }),
                )
                .text_color(cx.theme().foreground),
        );
        match theme::title_bar(window) {
            Some(bar) => bar
                .on_close_window(|_, window, cx| close(window, cx))
                .child(controls)
                .into_any_element(),
            None => h_flex()
                .flex_none()
                .px(px(BAR_PADDING))
                .child(controls)
                .into_any_element(),
        }
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("main-window")
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(px(style::TEXT_BODY))
            .child(self.title_bar(window, cx))
            .children(
                self.menu_bar
                    .as_ref()
                    .filter(|_| workspace::compact(window))
                    .map(|menu| {
                        div()
                            .h(px(MENU_HEIGHT))
                            .px(px(BAR_PADDING))
                            .flex_none()
                            .child(menu.clone())
                    }),
            )
            .child(div().flex_1().min_h_0().child(workspace::body(
                map_area(self.map.as_ref(), cx),
                window,
                cx,
            )))
            .child(status_bar(cx))
            .children(self.update_prompt.clone().map(|prompt| {
                div()
                    .absolute()
                    .top(px(PROMPT_TOP))
                    .right(px(PROMPT_RIGHT))
                    .child(prompt)
            }))
    }
}

/// Opens the map at the saved view, when the tile servers run.
fn open_map(window: &mut Window, cx: &mut Context<MainWindow>) -> Option<Entity<TileMap>> {
    let services = backend::map_services(cx)?;
    Some(cx.new(|cx| TileMap::new(services, BaseMap::None, window, cx)))
}

/// Keeps the map in step with what the servers serve.
fn follow_preview(window: &mut Window, cx: &mut Context<MainWindow>) -> Option<Subscription> {
    let preview: Entity<Preview> = backend::preview(cx)?;
    Some(cx.observe_in(&preview, window, |this, _, window, cx| {
        this.sync_map(window, cx);
    }))
}

/// Acts on the map sources panel's requests: zoom the map, open Settings,
/// report a problem. Its changes also redraw the Map sources tab's count.
fn follow_sources(cx: &mut Context<MainWindow>) -> Vec<Subscription> {
    let Some(panel) = sources::panel(cx) else {
        return Vec::new();
    };
    vec![
        cx.subscribe(&panel, |this, _, event, cx| {
            this.on_sources_event(event, cx);
        }),
        cx.observe(&panel, |_, _, cx| cx.notify()),
    ]
}

/// Redraws the tabs, the panel and the NIMBY Rails chip when the page, the
/// guide's progress or the rail overlay's links change.
fn follow_workspace(cx: &mut Context<MainWindow>) -> Vec<Subscription> {
    let workspace =
        workspace::state(cx).map(|workspace| cx.observe(&workspace, |_, _, cx| cx.notify()));
    let guide = get_started::state(cx).map(|guide| cx.observe(&guide, |_, _, cx| cx.notify()));
    let rail = crate::ui::rail::state(cx).map(|rail| cx.observe(&rail, |_, _, cx| cx.notify()));
    let notices = notices::state(cx).map(|state| cx.observe(&state, |_, _, cx| cx.notify()));
    workspace
        .into_iter()
        .chain(guide)
        .chain(rail)
        .chain(notices)
        .collect()
}

fn system_dark(window: &Window) -> bool {
    matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// The map area: the map, or why there's none and what to do about it.
fn map_area(map: Option<&Entity<TileMap>>, cx: &App) -> impl IntoElement {
    if let Some(map) = map {
        return div()
            .id("map-area")
            .flex_1()
            .h_full()
            .min_w_0()
            .child(map.clone())
            .into_any_element();
    }
    let reason = backend::status_line(cx);
    div()
        .id("map-area")
        .flex_1()
        .h_full()
        .min_w_0()
        .flex()
        .bg(style::background(cx))
        .child(
            Empty::new()
                .border_0()
                .header(
                    EmptyHeader::new()
                        .media(
                            EmptyMedia::new().child(
                                Icon::new(IconName::Map)
                                    .size(px(style::ICON_EMPTY))
                                    .text_color(style::muted_text(cx)),
                            ),
                        )
                        .title(EmptyTitle::new().child(MAP_UNAVAILABLE_TITLE))
                        .description(EmptyDescription::new().child(reason)),
                )
                .content(
                    EmptyContent::new().child(
                        h_flex()
                            .gap(px(style::SPACE_MD))
                            .child(
                                style::button(
                                    "map-restart",
                                    ButtonRole::Primary,
                                    RESTART_LABEL,
                                    cx,
                                )
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(RestartTurnout), cx);
                                }),
                            )
                            .child(
                                style::button(
                                    "map-report",
                                    ButtonRole::Secondary,
                                    REPORT_LABEL,
                                    cx,
                                )
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(ReportProblem), cx);
                                }),
                            ),
                    ),
                ),
        )
        .into_any_element()
}

fn status_bar(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .id("status-bar")
        .h(px(STATUS_BAR_HEIGHT))
        .flex_shrink_0()
        .px(px(BAR_PADDING))
        .justify_between()
        .text_size(px(style::TEXT_SECONDARY))
        .bg(theme.status_bar)
        .text_color(theme.muted_foreground)
        .border_t_1()
        .border_color(theme.status_bar_border)
        .child(
            h_flex()
                .gap(px(STATUS_DOT_GAP))
                .child(overlay_dot(cx))
                .child(backend::status_line(cx)),
        )
        .child(
            style::secondary(format!("{ORM_HOST}:{ORM_PORT}"), cx)
                .text_size(px(style::TEXT_OVERLINE)),
        )
}

/// Green while the rail overlay draws, amber when it can't.
fn overlay_dot(cx: &App) -> impl IntoElement {
    let ready = rail::state(cx).is_some_and(|rail| rail.read(cx).unavailable().is_none());
    let theme = cx.theme();
    div()
        .size(px(STATUS_DOT))
        .rounded_full()
        .bg(if ready { theme.success } else { theme.warning })
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui_kit::{QuitMode, TestAppContext};

    use super::*;
    use crate::{lifecycle, testing};

    #[gpui_kit::test]
    fn platform_windows_have_accessible_titles(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(|cx| {
            show(cx);
            super::super::settings::show(SettingsCategory::General, cx);
            super::super::about::show(cx);
        });
        cx.run_until_parked();
        for (kind, title) in [
            (Kind::Main, "Turnout"),
            (Kind::Settings, "Settings"),
            (Kind::About, "About Turnout"),
        ] {
            let super::super::Slot::Open(handle) = cx.update(|cx| super::super::slot(kind, cx))
            else {
                panic!("missing {kind:?}");
            };
            assert_eq!(
                gpui::VisualTestContext::from_window(handle, cx)
                    .window_title()
                    .as_deref(),
                Some(title)
            );
        }
    }

    #[gpui_kit::test]
    fn narrow_title_bar_keeps_help_and_settings_in_bounds(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        testing::init_app(cx);
        cx.update(|cx| {
            rail::init(rail::seam::fake::FakeRailBackend::new(), cx);
            get_started::init(
                get_started::seam::fake::FakeGetStarted::first_run(),
                show,
                cx,
            );
            show(cx);
        });
        cx.run_until_parked();
        let main = cx.update(open_handle).expect("main window");
        #[cfg(target_os = "linux")]
        cx.simulate_window_decorations_change(
            main,
            gpui::Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
        );
        cx.simulate_window_resize(main, size(px(MIN_WIDTH), px(MIN_HEIGHT)));
        cx.update_window(main, |_, window, cx| {
            window.render_frame(cx);
            let help = window.find("open-help").bounds();
            let settings = window.find("open-settings").bounds();
            let chip = window.find(rail::NIMBY_CHIP_ID).bounds();
            assert!(chip.right() <= help.left());
            assert!(chip.size.width > px(0.));
            assert!(help.right() <= settings.left());
            #[cfg(target_os = "linux")]
            for id in ["minimize", "maximize", "close"] {
                let control = window.find(id);
                assert!(control.visible(), "{id}");
                assert!(control.bounds().right() <= px(MIN_WIDTH));
                assert!(control.bounds().left() >= settings.right());
            }
            assert!(settings.right() <= px(MIN_WIDTH));
            assert!(help.size.width > px(0.) && settings.size.width > px(0.));
        })
        .expect("open window");
    }

    #[gpui_kit::test]
    fn closing_the_main_window_keeps_the_app_running(cx: &mut TestAppContext) {
        let backend = testing::init_app(cx);
        cx.update(show);
        cx.run_until_parked();
        let main = cx.update(open_handle).expect("the main window opened");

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
