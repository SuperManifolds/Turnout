//! The main window's workspace over fake backends: the page tabs in the title
//! bar, the panel with the page on show, and an empty map area. For running
//! and driver screenshots of every page.
//!
//! `GPUI_KIT_DRIVER=stdin cargo run -p turnout-app --example workspace
//! --features test-support,driver`. Environment variables pick a state:
//! - `TURNOUT_DEMO_FINISHED=1`: Get started is finished, so it has no tab.
//! - `TURNOUT_DEMO_EXISTING=1`: an install used before, so the banner shows.
//! - `TURNOUT_DEMO_PROBLEMS=1`: a held port, slow drawing, an unreachable
//!   railway data server and an old link, each on its page.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{
    ActiveTheme, IconName, Sizable, TitleBar, h_flex, h_resizable, resizable_panel, v_flex,
};
use gpui_kit::{
    App, AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, QuitMode,
    Render, Styled, Subscription, Window, WindowBounds, WindowOptions, div, px, size,
};
use turnout_app::ui::get_started::seam::fake::FakeGetStarted;
use turnout_app::ui::get_started::{self, Progress};
use turnout_app::ui::notices::seam::fake::FakeNotices;
use turnout_app::ui::notices::{self, FixedServer, OrmWarnings, PortProblem};
use turnout_app::ui::rail::seam::fake::FakeRailBackend;
use turnout_app::ui::rail::{self, OrmActivity, OrmLink};
use turnout_app::ui::sources;
use turnout_app::ui::workspace::{self, PagePanel, PageTabs, PanelToggle};

const WINDOW_WIDTH: f32 = 1200.0;
const WINDOW_HEIGHT: f32 = 800.0;
const TITLE_GAP: f32 = 8.0;
const BAR_PADDING: f32 = 12.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;
const APP_NAME: &str = "Turnout";
const MAP_LABEL: &str = "Map";
const STATUS: &str = "Rail overlay ready · serving 3 map sources";
const SPEED_QUERY: &str = "tracks=speed&nimbyScale=140&signals=speed&speedUnit=kmh";
const SIGNALS_QUERY: &str = "tracks=train_protection&theme=dark";

/// The main window's layout as `window::main` draws it, with an empty map.
struct Layout {
    _observing: Vec<Subscription>,
}

impl Layout {
    /// Redraws the tabs when the page, the guide or the sources change.
    fn new(cx: &mut Context<Self>) -> Self {
        let workspace =
            workspace::state(cx).map(|state| cx.observe(&state, |_, _, cx| cx.notify()));
        let guide = get_started::state(cx).map(|state| cx.observe(&state, |_, _, cx| cx.notify()));
        let sources = sources::panel(cx).map(|panel| cx.observe(&panel, |_, _, cx| cx.notify()));
        Self {
            _observing: workspace.into_iter().chain(guide).chain(sources).collect(),
        }
    }
}

impl Render for Layout {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let title = TitleBar::new()
            .child(
                h_flex()
                    .gap(px(TITLE_GAP))
                    .items_center()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(APP_NAME))
                    .child(PanelToggle)
                    .child(PageTabs),
            )
            .child(
                h_flex()
                    .px(px(BAR_PADDING))
                    .gap_1()
                    .child(Button::new("help").icon(IconName::BookOpen).small().ghost())
                    .child(
                        Button::new("settings")
                            .icon(IconName::Settings)
                            .small()
                            .ghost(),
                    ),
            );
        let map = div()
            .id("map-area")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.muted)
            .text_color(theme.muted_foreground)
            .child(MAP_LABEL);
        let body = h_resizable("workspace")
            .child(
                resizable_panel()
                    .size(px(workspace::PANEL_WIDTH))
                    .size_range(px(workspace::PANEL_MIN_WIDTH)..px(workspace::PANEL_MAX_WIDTH))
                    .visible(workspace::panel_open(cx))
                    .child(PagePanel),
            )
            .child(resizable_panel().child(map));
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(title)
            .child(div().flex_1().min_h_0().child(body))
            .child(
                h_flex()
                    .h(px(STATUS_BAR_HEIGHT))
                    .px(px(BAR_PADDING))
                    .text_xs()
                    .bg(theme.status_bar)
                    .text_color(theme.muted_foreground)
                    .border_t_1()
                    .border_color(theme.status_bar_border)
                    .child(STATUS),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(turnout_app::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            rail::init(rail_backend(), cx);
            sources::install(Rc::new(sources::fake::demo()), cx);
            notices::init(notices_backend(), cx);
            get_started::init(guide_backend(), |_| {}, cx);
            workspace::init(|_| {}, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::centered(
                    None,
                    size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
                    cx,
                ))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(Layout::new)).detach();
        });
}

fn demo(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.is_empty())
}

fn rail_backend() -> Rc<FakeRailBackend> {
    let backend = FakeRailBackend::new();
    let now = SystemTime::now();
    backend.set_links(vec![
        link("ORM Speed", SPEED_QUERY, "2026-12-17T16:00:00Z"),
        link("ORM Signals", SIGNALS_QUERY, "2026-12-17T16:05:00Z"),
    ]);
    let mut activity = vec![OrmActivity {
        query: Some(SPEED_QUERY.to_owned()),
        view: "orm".to_owned(),
        last_tilejson: Some(now - Duration::from_mins(20)),
        last_tile: Some(now - Duration::from_mins(2)),
        last_failed: false,
    }];
    if demo("TURNOUT_DEMO_PROBLEMS") {
        activity.push(OrmActivity {
            query: None,
            view: "orm".to_owned(),
            last_tilejson: Some(now - Duration::from_mins(90)),
            last_tile: Some(now - Duration::from_mins(80)),
            last_failed: false,
        });
    }
    backend.set_activity(activity);
    backend
}

fn link(name: &str, query: &str, copied_at: &str) -> OrmLink {
    OrmLink {
        name: name.to_owned(),
        query: query.to_owned(),
        copied_at: copied_at.to_owned(),
    }
}

fn notices_backend() -> Rc<FakeNotices> {
    let backend = FakeNotices::new();
    if demo("TURNOUT_DEMO_PROBLEMS") {
        backend.set_ports(vec![PortProblem {
            server: FixedServer::RailOverlay,
            port: 17854,
            reason: "Address already in use (os error 48)".to_owned(),
        }]);
        backend.set_warnings(OrmWarnings {
            slow: true,
            upstream_failing: true,
        });
        backend.set_first_source(Some("Tracing maps"));
    }
    backend
}

fn guide_backend() -> Rc<FakeGetStarted> {
    let backend = if demo("TURNOUT_DEMO_EXISTING") {
        FakeGetStarted::existing_user()
    } else {
        FakeGetStarted::first_run()
    };
    if demo("TURNOUT_DEMO_FINISHED") {
        backend.set_progress(Progress {
            done: true,
            step: 5,
        });
    }
    backend
}
