//! The main window's workspace over fake backends: the page tabs in the title
//! bar, the panel with the page on show, and an empty map area.
//!
//! Run it in a window:
//! `cargo run -p turnout-app --example workspace --features test-support`.
//! Environment variables pick a state:
//! - `TURNOUT_DEMO_FINISHED=1`: Get started is finished, so it has no tab.
//! - `TURNOUT_DEMO_EXISTING=1`: an install used before, so the banner shows.
//! - `TURNOUT_DEMO_PROBLEMS=1`: a held port, slow drawing, an unreachable
//!   railway data server and an old link, each on its page.
//!
//! `-- screens <dir>` opens no window: it draws every page offscreen, light
//! and dark, and writes the pictures to `<dir>`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{HeadlessAppContext, Task};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{
    ActiveTheme, IconName, Sizable, Theme, ThemeMode, TitleBar, h_flex, v_flex,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, QuitMode,
    Render, Styled, Subscription, Window, WindowBounds, WindowOptions, div, px, size,
};
use turnout_app::ui::get_started::seam::fake::FakeGetStarted;
use turnout_app::ui::get_started::{self, GetStartedStep, Progress};
use turnout_app::ui::notices::seam::fake::FakeNotices;
use turnout_app::ui::notices::{self, FixedServer, OrmWarnings, PortProblem};
use turnout_app::ui::rail::seam::fake::FakeRailBackend;
use turnout_app::ui::rail::{self, OrmActivity, OrmLink};
use turnout_app::ui::sources;
use turnout_app::ui::workspace::{self, Page};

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
const SCREENS_ARG: &str = "screens";
/// A map with a problem in the demo sources, for the inspector.
const DEMO_SELECTED_LAYER: &str = "layer-name-1-1";
/// Frames drawn before a picture, so layout and observers settle.
const SETTLE_FRAMES: usize = 4;

/// What the example starts with.
#[derive(Clone, Copy, Default)]
struct Demo {
    finished: bool,
    existing: bool,
    problems: bool,
}

impl Demo {
    fn from_env() -> Self {
        Self {
            finished: env_flag("TURNOUT_DEMO_FINISHED"),
            existing: env_flag("TURNOUT_DEMO_EXISTING"),
            problems: env_flag("TURNOUT_DEMO_PROBLEMS"),
        }
    }
}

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
        let panel = sources::panel(cx).map(|panel| cx.observe(&panel, |_, _, cx| cx.notify()));
        Self {
            _observing: workspace.into_iter().chain(guide).chain(panel).collect(),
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
                    .child(workspace::page_controls()),
            )
            .child(
                h_flex()
                    .px(px(BAR_PADDING))
                    .gap_1()
                    .items_center()
                    .child(rail::NimbyChip)
                    .child(turnout_app::ui::help::HelpMenu)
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
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(title)
            .child(div().flex_1().min_h_0().child(workspace::body(map, cx)))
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
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(SCREENS_ARG) {
        let dir = args
            .next()
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        screens(&dir);
        return;
    }
    let demo = Demo::from_env();
    gpui_kit::application()
        .with_assets(turnout_app::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            install(demo, cx);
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

fn install(demo: Demo, cx: &mut App) {
    gpui_kit::init(cx);
    rail::init(rail_backend(demo), cx);
    sources::install(Rc::new(sources::fake::demo()), cx);
    notices::init(notices_backend(demo), cx);
    get_started::init(guide_backend(demo), |_| {}, cx);
    workspace::init(|_| {}, cx);
}

/// One picture: the state it shows and how to get there.
struct Shot {
    name: &'static str,
    demo: Demo,
    show: fn(&mut HeadlessAppContext, gpui_kit::AnyWindowHandle),
}

const SHOTS: &[Shot] = &[
    Shot {
        name: "rail",
        demo: Demo {
            finished: false,
            existing: false,
            problems: false,
        },
        show: |cx, _| cx.update(|cx| workspace::select(Page::RailOverlay, cx)),
    },
    Shot {
        name: "customize",
        demo: Demo {
            finished: false,
            existing: false,
            problems: false,
        },
        show: |cx, _| cx.update(|cx| workspace::customize(true, cx)),
    },
    Shot {
        name: "sources",
        demo: Demo {
            finished: false,
            existing: false,
            problems: false,
        },
        show: |cx, window| {
            cx.update(|cx| workspace::select(Page::MapSources, cx));
            settle(cx, window);
            cx.update_window(window, |_, window, cx| {
                window.click(DEMO_SELECTED_LAYER, cx);
            })
            .expect("the window is open");
        },
    },
    Shot {
        name: "get-started",
        demo: Demo {
            finished: false,
            existing: false,
            problems: false,
        },
        show: |cx, _| {
            cx.update(|cx| {
                if let Some(guide) = get_started::state(cx) {
                    guide.update(cx, |guide, cx| guide.show(GetStartedStep::AddInNimby, cx));
                }
            });
        },
    },
    Shot {
        name: "rail-problems",
        demo: Demo {
            finished: true,
            existing: false,
            problems: true,
        },
        show: |cx, _| cx.update(|cx| workspace::select(Page::RailOverlay, cx)),
    },
    Shot {
        name: "sources-problems",
        demo: Demo {
            finished: true,
            existing: false,
            problems: true,
        },
        show: |cx, _| cx.update(|cx| workspace::select(Page::MapSources, cx)),
    },
    Shot {
        name: "rail-existing-user",
        demo: Demo {
            finished: false,
            existing: true,
            problems: false,
        },
        show: |cx, _| cx.update(|cx| workspace::select(Page::RailOverlay, cx)),
    },
];

/// Draws every [`SHOTS`] entry offscreen in light and dark into `dir`.
fn screens(dir: &Path) {
    std::fs::create_dir_all(dir).expect("the screens folder can be made");
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let suffix = if mode == ThemeMode::Dark {
            "dark"
        } else {
            "light"
        };
        for shot in SHOTS {
            let path = dir.join(format!("{}-{suffix}.png", shot.name));
            shoot(shot, mode, &path);
            println!("{}", path.display());
        }
    }
}

fn shoot(shot: &Shot, mode: ThemeMode, path: &Path) {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(turnout_app::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    let demo = shot.demo;
    cx.update(|cx| {
        install(demo, cx);
        cx.set_reduce_motion(true);
        Theme::change(mode, None, cx);
    });
    let opening = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds {
                    origin: gpui_kit::Point::default(),
                    size: size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(Layout::new),
        )
    });
    cx.run_until_parked();
    let (handle, _) = ready(opening).expect("the offscreen window opens");
    settle(&mut cx, handle);
    (shot.show)(&mut cx, handle);
    settle(&mut cx, handle);
    let image = cx
        .capture_screenshot(handle)
        .expect("offscreen rendering is available");
    image.save(path).expect("the picture is written");
}

fn settle(cx: &mut HeadlessAppContext, window: gpui_kit::AnyWindowHandle) {
    for _ in 0..SETTLE_FRAMES {
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
    }
}

fn ready<T: 'static>(task: Task<T>) -> T {
    use std::future::Future as _;
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(output) => output,
        std::task::Poll::Pending => panic!("the window has not opened"),
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.is_empty())
}

fn rail_backend(demo: Demo) -> Rc<FakeRailBackend> {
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
    if demo.problems {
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

fn notices_backend(demo: Demo) -> Rc<FakeNotices> {
    let backend = FakeNotices::new();
    if demo.problems {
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

fn guide_backend(demo: Demo) -> Rc<FakeGetStarted> {
    let backend = if demo.existing {
        FakeGetStarted::existing_user()
    } else {
        FakeGetStarted::first_run()
    };
    if demo.finished {
        backend.set_progress(Progress {
            done: true,
            step: 5,
        });
    }
    backend
}
