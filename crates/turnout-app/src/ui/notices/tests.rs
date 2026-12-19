//! The notices driven through their elements, over fake backends.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window,
    WindowHandle, div, px, size,
};

use super::seam::fake::FakeNotices;
use super::*;
use crate::ui::rail::seam::fake::FakeRailBackend;
use crate::ui::rail::{self, OrmActivity};

struct Host;

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(16.0))
            .child(AppBanner)
            .child(RailNotices)
            .child(SourcesNotices)
    }
}

fn open(
    cx: &mut TestAppContext,
    notices: Rc<FakeNotices>,
    rail_backend: Rc<FakeRailBackend>,
) -> WindowHandle<Root> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        rail::init(rail_backend, cx);
        init(notices, cx);
    });
    let window = cx.open_window(size(px(360.0), px(1200.0)), |window, cx| {
        let host = cx.new(|_| Host);
        Root::new(host, window, cx)
    });
    cx.run_until_parked();
    window
}

/// The accessible text of the notice `id`.
fn notice_text(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id)?.label().map(str::to_owned)
    })
    .expect("the window is open")
}

fn counter<A: gpui_kit::Action>(cx: &mut TestAppContext) -> Rc<std::cell::Cell<usize>> {
    let count = Rc::new(std::cell::Cell::new(0));
    let seen = Rc::clone(&count);
    cx.update(|cx| {
        cx.on_action(move |_: &A, _| seen.set(seen.get() + 1));
    });
    count
}

fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

/// What `task` resolved to once everything ran.
fn resolve(cx: &mut TestAppContext, task: Task<bool>) -> Option<bool> {
    let result = Rc::new(std::cell::Cell::new(None));
    let written = Rc::clone(&result);
    cx.foreground_executor()
        .spawn(async move { written.set(Some(task.await)) })
        .detach();
    cx.run_until_parked();
    result.get()
}

fn recent_tiles() -> OrmActivity {
    OrmActivity {
        query: Some("tracks=speed".to_owned()),
        view: ORM_VIEW.to_owned(),
        last_tilejson: None,
        last_tile: Some(SystemTime::now() - Duration::from_mins(2)),
        last_failed: false,
    }
}

#[gpui_kit::test]
fn nothing_shows_when_nothing_is_wrong(cx: &mut TestAppContext) {
    let window = open(cx, FakeNotices::new(), FakeRailBackend::new());
    for id in [SLOW_ID, UPSTREAM_ID, OLD_LINK_ID] {
        assert_eq!(notice_text(cx, window, id), None, "{id}");
    }
    assert_eq!(notice_text(cx, window, indexed_id(PORT_ID, 0)), None);
}

#[gpui_kit::test]
fn held_ports_have_separate_details_and_offer_a_restart(cx: &mut TestAppContext) {
    let notices = FakeNotices::new();
    let reason = "Address already in use (os error 48)";
    notices.set_ports(vec![
        PortProblem {
            server: FixedServer::RailOverlay,
            port: 17854,
            reason: reason.into(),
        },
        PortProblem {
            server: FixedServer::CartoMetro,
            port: 17972,
            reason: reason.into(),
        },
    ]);
    let window = open(cx, notices, FakeRailBackend::new());
    let banner = |cx: &mut TestAppContext, index| {
        notice_text(cx, window, indexed_id(PORT_ID, index)).expect("port banner")
    };
    for (index, server, port) in [(0, "Rail overlay", "17854"), (1, "CartoMetro", "17972")] {
        let text = banner(cx, index);
        assert!(text.contains(server) && text.contains(port), "{text}");
        assert!(!text.contains(reason));
    }
    assert_eq!(notice_text(cx, window, indexed_id(PORT_ID, 2)), None);
    click(cx, window, "notice-port-details-1");
    assert!(!banner(cx, 0).contains(reason));
    assert!(banner(cx, 1).contains(reason));
    click(cx, window, "notice-port-details-0");
    click(cx, window, "notice-port-details-1");
    assert!(banner(cx, 0).contains(reason));
    assert!(!banner(cx, 1).contains(reason));

    let restarts = counter::<RestartTurnout>(cx);
    click(cx, window, indexed_id(RESTART_ID, 0));
    assert_eq!(restarts.get(), 1);
}

#[gpui_kit::test]
fn slow_drawing_and_an_unreachable_server_say_what_to_do(cx: &mut TestAppContext) {
    let notices = FakeNotices::new();
    notices.set_warnings(OrmWarnings {
        slow: true,
        upstream_failing: true,
    });
    let window = open(cx, Rc::clone(&notices), FakeRailBackend::new());
    assert!(notice_text(cx, window, "notice-summary").is_some());
    assert!(notice_text(cx, window, SLOW_ID).is_none());
    click(cx, window, "notice-toggle");
    assert!(notice_text(cx, window, SLOW_ID).is_some_and(|text| text.starts_with(SLOW_TITLE)));
    assert!(
        notice_text(cx, window, UPSTREAM_ID).is_some_and(|text| text.starts_with(UPSTREAM_TITLE))
    );

    let graphics = counter::<ChooseGraphicsCard>(cx);
    let server = counter::<OpenRailOverlayServer>(cx);
    click(cx, window, GRAPHICS_ID);
    click(cx, window, SERVER_SETTINGS_ID);
    assert_eq!((graphics.get(), server.get()), (1, 1));

    notices.set_warnings(OrmWarnings::default());
    click(cx, window, RETRY_ID);
    assert_eq!(
        notice_text(cx, window, UPSTREAM_ID),
        None,
        "Retry re-reads the server's state"
    );
}

#[gpui_kit::test]
fn an_old_link_to_the_first_source_is_explained(cx: &mut TestAppContext) {
    let notices = FakeNotices::new();
    notices.set_first_source(Some("Tracing maps"));
    let rail_backend = FakeRailBackend::new();
    rail_backend.set_activity(vec![OrmActivity {
        query: None,
        ..recent_tiles()
    }]);
    let window = open(cx, notices, rail_backend);
    let text = notice_text(cx, window, OLD_LINK_ID).unwrap_or_default();
    assert!(
        text.contains("If it was meant for “Tracing maps”"),
        "{text}"
    );
}

#[gpui_kit::test]
fn disabling_keep_running_requests_quit_instead_of_a_tray_notice(cx: &mut TestAppContext) {
    let backend = FakeNotices::new();
    let window = open(cx, backend.clone(), FakeRailBackend::new());
    let quits = counter::<QuitOnClose>(cx);
    backend.quit_on_close.set(true);
    let close = cx
        .update_window(window.into(), |_, window, cx| first_close(window, cx))
        .expect("window");
    cx.run_until_parked();
    assert!(
        !close,
        "the app handles quitting, including any confirmation"
    );
    assert_eq!(quits.get(), 1);
    assert!(!backend.tray_notice_shown());
}

#[gpui_kit::test]
fn the_first_close_explains_the_tray_once(cx: &mut TestAppContext) {
    let notices = FakeNotices::new();
    let window = open(cx, Rc::clone(&notices), FakeRailBackend::new());

    let close_now = cx
        .update_window(window.into(), |_, window, cx| first_close(window, cx))
        .expect("the window is open");
    assert!(!close_now, "the window waits for the notice");
    assert!(cx.has_pending_prompt());
    assert!(notices.tray_notice_shown());
    cx.simulate_prompt_answer(CLOSE_OK);
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        0,
        "the window closes once the notice is read"
    );

    let again = open(cx, notices, FakeRailBackend::new());
    let close_now = cx
        .update_window(again.into(), |_, window, cx| first_close(window, cx))
        .expect("the window is open");
    assert!(close_now, "later closes go ahead");
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
fn quitting_asks_only_while_nimby_rails_uses_turnout(cx: &mut TestAppContext) {
    let rail_backend = FakeRailBackend::new();
    let window = open(cx, FakeNotices::new(), Rc::clone(&rail_backend));
    let quit = cx
        .update_window(window.into(), |_, window, cx| confirm_quit(window, cx))
        .expect("the window is open");
    assert!(!cx.has_pending_prompt());
    assert_eq!(resolve(cx, quit), Some(true));

    rail_backend.set_activity(vec![recent_tiles()]);
    cx.update(rail::refresh);
    let quit = cx
        .update_window(window.into(), |_, window, cx| confirm_quit(window, cx))
        .expect("the window is open");
    if cfg!(target_os = "linux") {
        assert_eq!(
            notice_text(cx, window, "cancel").as_deref(),
            Some(QUIT_ANSWERS[1])
        );
        click(cx, window, "cancel");
    } else {
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(QUIT_ANSWERS[1]);
    }
    cx.run_until_parked();
    assert_eq!(
        resolve(cx, quit),
        Some(false),
        "Keep running keeps Turnout running"
    );
}

#[gpui_kit::test]
fn a_refresh_redraws_only_when_a_notice_changed(cx: &mut TestAppContext) {
    let notices = FakeNotices::new();
    open(cx, Rc::clone(&notices), FakeRailBackend::new());
    let state = cx.update(|cx| super::state(cx)).expect("installed");
    let redraws = Rc::new(std::cell::Cell::new(0));
    let count = Rc::clone(&redraws);
    let _observer = cx.update(|cx| cx.observe(&state, move |_, _| count.set(count.get() + 1)));

    state.update(cx, NoticesState::refresh);
    assert_eq!(redraws.get(), 0, "nothing changed");
    notices.set_warnings(OrmWarnings {
        slow: true,
        upstream_failing: false,
    });
    state.update(cx, NoticesState::refresh);
    assert_eq!(redraws.get(), 1, "the slow notice appears");
    state.update(cx, NoticesState::refresh);
    assert_eq!(redraws.get(), 1);
}

#[gpui_kit::test]
fn a_fresh_group_tile_alone_requires_confirmation(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeNotices::new(), rail.clone());
    rail.group_tile.set(Some(SystemTime::now()));
    let quit = cx
        .update_window(window.into(), |_, window, cx| confirm_quit(window, cx))
        .expect("the window is open");
    if cfg!(target_os = "linux") {
        assert_eq!(
            notice_text(cx, window, "ok").as_deref(),
            Some(QUIT_ANSWERS[0])
        );
        click(cx, window, "ok");
    } else {
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(QUIT_ANSWERS[0]);
    }
    cx.run_until_parked();
    assert_eq!(resolve(cx, quit), Some(true));
}
