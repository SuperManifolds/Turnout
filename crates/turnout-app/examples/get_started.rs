//! Get started in the main window's sidebar column, over fake backends, for
//! running and driver screenshots.
//!
//! `GPUI_KIT_DRIVER=stdin cargo run -p turnout-app --example get_started
//! --features test-support,driver`. Environment variables pick a state:
//! - `TURNOUT_DEMO_EXISTING=1`: an install used before, so the banner shows.
//! - `TURNOUT_DEMO_PROBLEMS=1`: a held port, slow drawing, an unreachable
//!   railway data server and an old link, in the notices.
//! - `TURNOUT_DEMO_CHECK=opened|loading|failing`: what NIMBY Rails did with
//!   the Speed link, for step 3's live check.
//! - `TURNOUT_DEMO_OS=macos|linux`: step 4 for that system (Windows otherwise).

use std::rc::Rc;
use std::time::SystemTime;

use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, QuitMode,
    Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window, WindowBounds,
    WindowOptions, px, size,
};
use turnout_app::ui::get_started::seam::fake::FakeGetStarted;
use turnout_app::ui::get_started::{self, GetStarted};
use turnout_app::ui::notices::seam::fake::FakeNotices;
use turnout_app::ui::notices::{
    self, AppBanner, FixedServer, OrmWarnings, PortProblem, RailNotices, SourcesNotices,
};
use turnout_app::ui::rail::seam::fake::FakeRailBackend;
use turnout_app::ui::rail::{self, OrmActivity, RailSection};
use turnout_app::ui::settings::model::{LaunchOs, LaunchSetup};
use turnout_app::ui::style;

const WINDOW_WIDTH: f32 = 1100.0;
const SIDEBAR_WIDTH: f32 = 320.0;
const WINDOW_HEIGHT: f32 = 900.0;
const SIDEBAR_PADDING: f32 = style::SPACE_XL;
const SIDEBAR_GAP: f32 = style::SPACE_2XL;
const LINUX_OPTIONS: &str = "\"/home/sam/.config/io.sorlie.turnout/launch-nimby.sh\" %command%";

/// The main window's layout: the sidebar column and an empty map area.
struct Layout;

impl Render for Layout {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let sidebar = v_flex()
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
        let sidebar = if get_started::is_active(cx) {
            sidebar.child(GetStarted)
        } else {
            sidebar
                .child(AppBanner)
                .child(RailNotices)
                .child(SourcesNotices)
                .child(RailSection)
        };
        h_flex()
            .size_full()
            .font_family(theme.font_family.clone())
            .text_size(px(style::TEXT_BODY))
            .bg(theme.background)
            .child(sidebar)
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            turnout_app::theme::init(cx);
            rail::init(rail_backend(), cx);
            notices::init(notices_backend(), cx);
            get_started::init(guide_backend(), |_| {}, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Turnout Get started".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                notices::install_close_notice(window, cx);
                cx.new(|_| Layout)
            })
            .detach();
        });
}

fn demo(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn rail_backend() -> Rc<FakeRailBackend> {
    let backend = FakeRailBackend::new();
    if demo("TURNOUT_DEMO_PROBLEMS").is_some() {
        backend.set_activity(vec![OrmActivity {
            query: None,
            view: "orm".to_owned(),
            last_tilejson: Some(SystemTime::now()),
            last_tile: None,
            last_failed: false,
        }]);
    }
    let Some(check) = demo("TURNOUT_DEMO_CHECK") else {
        return backend;
    };
    let mut speed = backend.defaults().clone();
    speed.extend(rail::model::preset_options("Speed"));
    let query = turnout_core::orm_url::encode(&speed, backend.defaults());
    let now = SystemTime::now();
    backend.set_activity(vec![OrmActivity {
        query: Some(query),
        view: "orm".to_owned(),
        last_tilejson: Some(now),
        last_tile: (check != "opened").then_some(now),
        last_failed: check == "failing",
    }]);
    backend
}

fn notices_backend() -> Rc<FakeNotices> {
    let backend = FakeNotices::new();
    if demo("TURNOUT_DEMO_PROBLEMS").is_some() {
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
    let backend = if demo("TURNOUT_DEMO_EXISTING").is_some() {
        FakeGetStarted::existing_user()
    } else {
        FakeGetStarted::first_run()
    };
    match demo("TURNOUT_DEMO_OS").as_deref() {
        Some("macos") => backend.set_launch(LaunchSetup {
            os: LaunchOs::MacOs,
            launch_options: None,
            nimby_detected: false,
        }),
        Some("linux") => {
            backend.set_launch(LaunchSetup {
                os: LaunchOs::Linux,
                launch_options: Some(LINUX_OPTIONS.to_owned()),
                nimby_detected: true,
            });
            backend.set_tray_shown(false);
        }
        _ => {}
    }
    backend
}
