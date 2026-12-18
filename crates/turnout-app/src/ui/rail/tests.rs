//! The rail overlay panel driven through its elements, over the fake backend.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window,
    WindowHandle, div, px, size,
};
use turnout_core::orm_url;

use super::model::{self, ORM_VIEW};
use super::seam::fake::FakeRailBackend;
use super::seam::{OrmActivity, OrmLink, RailBackend};
use super::{
    COPY_ID, LINK_COPY_ID, LINK_DETAIL_ID, LINK_NAME_ID, LINK_STATUS_ID, PRESET_ID, RailSection,
    indexed_id,
};

const WINDOW_WIDTH: f32 = 360.0;
const WINDOW_HEIGHT: f32 = 900.0;
const SPEED_CARD: usize = 1;
const SIGNALS_CARD: usize = 2;
const SPEED_QUERY: &str = "tracks=speed&nimbyScale=140&signals=speed";

/// A window holding only the rail overlay section, as the sidebar does.
struct Host;

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(16.0)).child(RailSection)
    }
}

fn open(cx: &mut TestAppContext, backend: Rc<FakeRailBackend>) -> WindowHandle<Root> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::init(backend, cx);
    });
    cx.open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
        let host = cx.new(|_| Host);
        Root::new(host, window, cx)
    })
}

/// The URL a link copied with `preset` applied over the defaults must carry.
fn expected_url(backend: &FakeRailBackend, preset: &str) -> String {
    let mut options = backend.defaults().clone();
    options.extend(model::preset_options(preset));
    format!(
        "http://127.0.0.1:17854/orm/tilejson.json?{}",
        orm_url::encode(&options, backend.defaults())
    )
}

fn clipboard(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[gpui_kit::test]
fn hiding_the_preview_leaves_the_served_link_alone(cx: &mut TestAppContext) {
    let backend = FakeRailBackend::new();
    let window = open(cx, backend.clone());
    let expected = expected_url(&backend, "Speed");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("rail-preview", cx);
        window.click(indexed_id(PRESET_ID, SPEED_CARD), cx);
        assert!(!super::state(cx).expect("rail").read(cx).preview_visible());
        window.click(COPY_ID, cx);
    })
    .expect("window");
    assert_eq!(clipboard(cx), Some(expected));
}

#[gpui_kit::test]
fn copying_puts_the_exact_url_on_the_clipboard(cx: &mut TestAppContext) {
    let backend = FakeRailBackend::new();
    let window = open(cx, Rc::clone(&backend));
    let expected = expected_url(&backend, "Speed");

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(indexed_id(PRESET_ID, SPEED_CARD), cx);
        window.click(COPY_ID, cx);
        assert_eq!(window.find(COPY_ID).label(), Some("Copied"));
        assert_eq!(
            window.find(indexed_id(LINK_NAME_ID, 0)).label(),
            Some("ORM Speed")
        );
    })
    .expect("the window is open");

    assert_eq!(clipboard(cx), Some(expected.clone()));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(COPY_ID).label(),
            Some("Copy link for NIMBY Rails")
        );
    })
    .expect("the window is open");
    let links = backend.orm_links();
    assert_eq!(links.len(), 1, "the copy is recorded in orm_links");
    assert_eq!(model::link_url(&links[0].query), expected);
}

#[gpui_kit::test]
fn a_preset_picked_after_copying_leaves_the_copied_link_alone(cx: &mut TestAppContext) {
    let backend = FakeRailBackend::new();
    let window = open(cx, Rc::clone(&backend));
    let speed = expected_url(&backend, "Speed");

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(indexed_id(PRESET_ID, SPEED_CARD), cx);
        window.click(COPY_ID, cx);
        window.click(indexed_id(PRESET_ID, SIGNALS_CARD), cx);
        assert_eq!(
            window.find(indexed_id(PRESET_ID, SPEED_CARD)).checked(),
            Some(false)
        );
        assert_eq!(
            window.find(indexed_id(PRESET_ID, SIGNALS_CARD)).checked(),
            Some(true)
        );
        window.click(indexed_id(LINK_COPY_ID, 0), cx);
    })
    .expect("the window is open");

    assert_eq!(clipboard(cx), Some(speed.clone()));
    assert_eq!(model::link_url(&backend.orm_links()[0].query), speed);
    assert_eq!(
        backend.orm_options().get(model::TRACKS_KEY),
        Some(&serde_json::json!("train_protection")),
        "the preset reached the backend"
    );

    cx.update_window(window.into(), |_, window, cx| window.click(COPY_ID, cx))
        .expect("the window is open");
    let signals = expected_url(&backend, "Signals");
    assert_eq!(clipboard(cx), Some(signals));
    let urls: Vec<String> = backend
        .orm_links()
        .iter()
        .map(|link| model::link_url(&link.query))
        .collect();
    assert_eq!(urls.len(), 2);
    assert_eq!(urls[0], speed, "the first link keeps its settings");
}

#[gpui_kit::test]
fn the_list_shows_each_link_and_what_nimby_rails_did(cx: &mut TestAppContext) {
    let backend = FakeRailBackend::new();
    let now = SystemTime::now();
    backend.set_links(vec![
        OrmLink {
            name: "ORM Speed".to_owned(),
            query: SPEED_QUERY.to_owned(),
            copied_at: "2026-12-17T16:00:00Z".to_owned(),
        },
        OrmLink {
            name: "ORM Signals".to_owned(),
            query: "tracks=train_protection".to_owned(),
            copied_at: "2026-12-17T16:05:00Z".to_owned(),
        },
    ]);
    backend.set_activity(vec![
        OrmActivity {
            query: Some(SPEED_QUERY.to_owned()),
            view: ORM_VIEW.to_owned(),
            last_tilejson: Some(now - Duration::from_mins(10)),
            last_tile: Some(now - Duration::from_secs(3 * 60 + 10)),
            last_failed: false,
        },
        OrmActivity {
            query: None,
            view: ORM_VIEW.to_owned(),
            last_tilejson: Some(now - Duration::from_secs(60)),
            last_tile: None,
            last_failed: false,
        },
    ]);
    let window = open(cx, backend);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = |kind: &str, index| {
            window
                .find(indexed_id(kind, index))
                .label()
                .map(str::to_owned)
        };
        assert_eq!(row(LINK_NAME_ID, 0).as_deref(), Some("ORM Speed"));
        assert_eq!(
            row(LINK_STATUS_ID, 0).as_deref(),
            Some("In NIMBY Rails · 3 min ago")
        );
        assert_eq!(row(LINK_DETAIL_ID, 0).as_deref(), Some("Speed · 140%"));
        assert_eq!(row(LINK_NAME_ID, 1).as_deref(), Some("ORM Signals"));
        assert_eq!(row(LINK_STATUS_ID, 1).as_deref(), Some("Not seen yet"));
        assert_eq!(row(LINK_NAME_ID, 2).as_deref(), Some("Old link"));
        assert_eq!(
            row(LINK_DETAIL_ID, 2).as_deref(),
            Some("Follows Turnout's current settings")
        );
        assert_eq!(
            row(LINK_STATUS_ID, 2).as_deref(),
            Some("NIMBY Rails opened this link")
        );
        assert!(window.find(indexed_id(LINK_STATUS_ID, 0)).visible());
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn a_copy_is_refused_while_the_overlay_cannot_draw(cx: &mut TestAppContext) {
    let backend = FakeRailBackend::new();
    backend.set_unavailable(Some("No Vulkan driver was found.".to_owned()));
    let window = open(cx, Rc::clone(&backend));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(COPY_ID, cx);
        assert!(window.try_find(indexed_id(LINK_COPY_ID, 0)).is_none());
    })
    .expect("the window is open");

    assert_eq!(clipboard(cx), None);
    assert_eq!(backend.orm_links(), Vec::new());
}

#[gpui_kit::test]
fn a_refresh_redraws_only_when_the_links_or_their_status_changed(cx: &mut TestAppContext) {
    let backend = FakeRailBackend::new();
    open(cx, Rc::clone(&backend));
    let state = cx.update(|cx| super::state(cx)).expect("installed");
    let redraws = Rc::new(std::cell::Cell::new(0));
    let count = Rc::clone(&redraws);
    let _observer = cx.update(|cx| cx.observe(&state, move |_, _| count.set(count.get() + 1)));

    state.update(cx, super::RailState::refresh);
    assert_eq!(redraws.get(), 0, "nothing changed");
    backend.set_activity(vec![OrmActivity {
        query: None,
        view: ORM_VIEW.to_owned(),
        last_tilejson: None,
        last_tile: Some(SystemTime::now()),
        last_failed: false,
    }]);
    state.update(cx, super::RailState::refresh);
    assert_eq!(redraws.get(), 1, "NIMBY Rails loaded tiles");
    state.update(cx, super::RailState::refresh);
    assert_eq!(redraws.get(), 1, "still less than a minute ago");
}
