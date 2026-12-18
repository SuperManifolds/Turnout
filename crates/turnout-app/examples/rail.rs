//! The rail overlay panel on its own in a window, over a fake backend with
//! two copied links and some NIMBY Rails activity, for running and
//! screenshots.
//!
//! Screenshots: `printf 'click id:rail-copy-link\nscreenshot /tmp/rail.png\nquit\n' |
//! GPUI_KIT_DRIVER=stdin cargo run -p turnout-app --features driver --example rail`.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, QuitMode,
    Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window, WindowBounds,
    WindowOptions, px, size,
};
use turnout_app::ui::rail::seam::fake::FakeRailBackend;
use turnout_app::ui::rail::{self, OrmActivity, OrmLink, RailSection};
use turnout_app::ui::style;

const WINDOW_WIDTH: f32 = 1100.0;
const SIDEBAR_WIDTH: f32 = 320.0;
const WINDOW_HEIGHT: f32 = 900.0;
const SIDEBAR_PADDING: f32 = style::SPACE_XL;
const SPEED_QUERY: &str = "tracks=speed&nimbyScale=140&signals=speed&speedUnit=kmh";
const SIGNALS_QUERY: &str = "tracks=train_protection&boxes=plain&pois=train_protection&signals=main%2Cdistant%2Ctrain_protection%2Cstation%2Cradio%2Cshunting%2Cother&theme=dark";

/// The main window's layout around the panel: the sidebar column and an
/// empty map area.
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
            .overflow_y_scroll()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(RailSection);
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
            rail::init(fake_backend(), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Turnout rail overlay".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Layout)).detach();
        });
}

fn fake_backend() -> Rc<FakeRailBackend> {
    let backend = FakeRailBackend::new();
    let now = SystemTime::now();
    backend.set_links(vec![
        link("ORM Speed", SPEED_QUERY, "2026-12-17T16:00:00Z"),
        link("ORM Signals", SIGNALS_QUERY, "2026-12-17T16:05:00Z"),
    ]);
    backend.set_activity(vec![
        OrmActivity {
            query: Some(SPEED_QUERY.to_owned()),
            view: "orm".to_owned(),
            last_tilejson: Some(now - Duration::from_mins(20)),
            last_tile: Some(now - Duration::from_mins(2)),
            last_failed: false,
        },
        OrmActivity {
            query: None,
            view: "orm".to_owned(),
            last_tilejson: Some(now - Duration::from_mins(90)),
            last_tile: Some(now - Duration::from_mins(80)),
            last_failed: false,
        },
    ]);
    backend
}

fn link(name: &str, query: &str, copied_at: &str) -> OrmLink {
    OrmLink {
        name: name.to_owned(),
        query: query.to_owned(),
        copied_at: copied_at.to_owned(),
    }
}
