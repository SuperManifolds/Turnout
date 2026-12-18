//! The Help menu and About in a window, with "Report a problem" wired to fake
//! sources and a Sentry client that keeps reports in memory, for driver
//! screenshots:
//!
//! ```sh
//! printf 'click id:open-help\nclick label:Report a problem...\nwindows\nquit\n' \
//!   | GPUI_KIT_DRIVER=stdin cargo run -p turnout-app --example help --features test-support,driver
//! ```
//!
//! `-- report` opens the report form at startup.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBounds, WindowOptions, div, px, size,
};
use turnout_app::ui::help::report::fake::FakeSources;
use turnout_app::ui::help::{
    self, About, HelpMenu, ReportProblem, ShowAbout, ShowAddInNimby, ShowStartWithNimby,
};

const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 640.0;
const PADDING: f32 = 16.0;
const REPORT_ARG: &str = "report";

struct HelpWindow;

impl Render for HelpWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("help-window")
            .size_full()
            .p(px(PADDING))
            .overflow_y_scroll()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(HelpMenu)
            .child(About)
    }
}

/// A Sentry client whose transport keeps envelopes in memory.
fn bind_offline_sentry() -> Arc<sentry::test::TestTransport> {
    let transport = sentry::test::TestTransport::new();
    let mut options = sentry::ClientOptions::default();
    options.dsn = "https://public@sentry.invalid/1".parse().ok();
    options.transport = Some(Arc::new(Arc::clone(&transport)));
    sentry::Hub::current().bind_client(Some(Arc::new(options.into())));
    transport
}

fn main() {
    let _transport = bind_offline_sentry();
    let open_report = std::env::args().nth(1).as_deref() == Some(REPORT_ARG);
    gpui_kit::application()
        .with_assets(turnout_app::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            turnout_app::theme::init(cx);
            help::init(Rc::new(FakeSources), cx);
            cx.on_action(|_: &ShowAddInNimby, _| println!("Get started: Add it in NIMBY Rails"));
            cx.on_action(|_: &ShowStartWithNimby, _| println!("Settings: Start with NIMBY Rails"));
            cx.on_action(|_: &ShowAbout, _| println!("About Turnout"));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(WIDTH), px(HEIGHT)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| HelpWindow)).detach();
            if open_report {
                cx.dispatch_action(&ReportProblem);
            }
        });
}
