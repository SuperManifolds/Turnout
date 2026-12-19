//! The workspace driven through its tabs and pages, over fake backends.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    App, AppContext, Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window,
    WindowHandle, div, px, size,
};

use super::*;
use crate::ui::get_started::seam::fake::FakeGetStarted;
use crate::ui::get_started::{self, Progress};
use crate::ui::notices::{self, seam::fake::FakeNotices};
use crate::ui::rail::seam::fake::FakeRailBackend;
use crate::ui::rail::{self, RailBackend};
use crate::ui::sources::backend::{
    LayerInfo, LayerKind, LayerProblem, NimbyActivity, SourceInfo, SourcesBackend, SourcesSnapshot,
};
use crate::ui::sources::fake::{Call, FakeSources};
use crate::ui::sources::panel::{
    INSPECTOR_FIX_ID, INSPECTOR_ID, INSPECTOR_NAME_ID, INSPECTOR_PROBLEM_ID,
};

const WINDOW: (f32, f32) = (420.0, 1000.0);
const FINISHED: Progress = Progress {
    done: true,
    step: 5,
};

/// The title bar's tabs over the panel, as the main window lays them out.
struct Host;

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(PageTabs)
            .child(div().h(px(WINDOW.1 - 40.0)).child(PagePanel))
    }
}

#[gpui_kit::test]
fn minimum_window_keeps_the_inspector_wide_enough(cx: &mut TestAppContext) {
    struct Main;
    impl Render for Main {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            body(div(), window, cx)
        }
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::ui::sources::install(tracing_source(), cx);
        init(no_window, cx);
        select(Page::MapSources, cx);
    });
    let window = cx.open_window(size(px(640.), px(480.)), |window, cx| {
        let host = cx.new(|_| Main);
        Root::new(host, window, cx)
    });
    cx.run_until_parked();
    click(cx, window, "layer-name-1-1");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let inspector = window.find(INSPECTOR_ID).bounds();
        let remove = window.find("inspector-remove").bounds();
        assert!(inspector.size.width >= px(PANEL_MIN_WIDTH), "{inspector:?}");
        assert!(remove.right() <= inspector.right(), "{remove:?}");
    })
    .expect("open window");
}

fn no_window(_: &mut App) {}

fn open(
    cx: &mut TestAppContext,
    guide: Rc<FakeGetStarted>,
    sources: Rc<FakeSources>,
    rail_backend: Rc<FakeRailBackend>,
) -> WindowHandle<Root> {
    open_with_notices(cx, guide, sources, rail_backend, FakeNotices::new())
}

fn open_with_notices(
    cx: &mut TestAppContext,
    guide: Rc<FakeGetStarted>,
    sources: Rc<FakeSources>,
    rail_backend: Rc<FakeRailBackend>,
    notices: Rc<FakeNotices>,
) -> WindowHandle<Root> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        rail::init(rail_backend, cx);
        crate::ui::sources::install(sources, cx);
        notices::init(notices, cx);
        get_started::init(guide, no_window, cx);
        init(no_window, cx);
    });
    let window = cx.open_window(size(px(WINDOW.0), px(WINDOW.1)), |window, cx| {
        let host = cx.new(|_| Host);
        Root::new(host, window, cx)
    });
    cx.run_until_parked();
    window
}

fn finished_guide() -> Rc<FakeGetStarted> {
    let guide = FakeGetStarted::first_run();
    guide.set_progress(FINISHED);
    guide
}

fn no_sources() -> Rc<FakeSources> {
    Rc::new(FakeSources::new(SourcesSnapshot::default()))
}

fn layer(id: u32, name: &str, problem: Option<LayerProblem>) -> LayerInfo {
    LayerInfo {
        id,
        name: name.to_owned(),
        kind: LayerKind::GeoJson,
        visible: true,
        opacity: 0.8,
        bbox: [10.6, 59.8, 10.9, 60.0],
        city_view: None,
        problem,
    }
}

/// One source with a working map and one whose file is gone.
fn tracing_source() -> Rc<FakeSources> {
    Rc::new(FakeSources::new(SourcesSnapshot {
        sources: vec![SourceInfo {
            id: 1,
            name: "Tracing".to_owned(),
            tilejson_url: "http://127.0.0.1:17855/tilejson.json".to_owned(),
            nimby: NimbyActivity::NotSeen,
            layers: vec![
                layer(1, "Oslo 1938 survey", None),
                layer(
                    2,
                    "Station plans",
                    Some(LayerProblem::FileMissing(PathBuf::from(
                        "/Users/kari/Maps/station-plans.geojson",
                    ))),
                ),
            ],
            held_layers: Vec::new(),
        }],
        ..SourcesSnapshot::default()
    }))
}

fn has(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) -> bool {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .expect("the window is open")
}

fn label(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) -> Option<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id)?;
        window.find(id).label().map(str::to_owned)
    })
    .expect("the window is open")
}

fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) {
    let id = SharedString::from(id.to_owned());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

/// Clicks `page`'s tab in the segmented control.
fn click_tab(cx: &mut TestAppContext, window: WindowHandle<Root>, page: Page) {
    let guide_tab = cx.update(|cx| get_started::has_tab(cx));
    let index = tab_pages(guide_tab)
        .iter()
        .position(|tab| *tab == page)
        .expect("the page has a tab");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within(TABS_ID).click(index, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

fn guide_tab(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| get_started::has_tab(cx))
}

fn dispatch(cx: &mut TestAppContext, window: WindowHandle<Root>, action: impl gpui_kit::Action) {
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_action(Box::new(action), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

fn current(cx: &mut TestAppContext) -> Page {
    cx.update(|cx| page(cx))
}

/// The name of the page the panel shows.
fn shown(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Option<String> {
    label(cx, window, PAGE_ID)
}

#[gpui_kit::test]
fn a_first_run_opens_on_get_started_and_skipping_hands_back_to_the_rail_overlay(
    cx: &mut TestAppContext,
) {
    let window = open(
        cx,
        FakeGetStarted::first_run(),
        no_sources(),
        FakeRailBackend::new(),
    );
    assert_eq!(current(cx), Page::GetStarted);
    assert_eq!(shown(cx, window).as_deref(), Some("Get started"));
    assert!(has(cx, window, get_started::GUIDE_ID));
    assert!(guide_tab(cx));
    assert_eq!(cx.update(|cx| get_started::progress_label(cx)), None);

    click(cx, window, get_started::START_ID);
    assert_eq!(
        cx.update(|cx| get_started::progress_label(cx)).as_deref(),
        Some("1/5")
    );

    click(cx, window, get_started::SKIP_ID);
    assert_eq!(shown(cx, window).as_deref(), Some("Rail overlay"));
    assert!(
        has(cx, window, get_started::FINISH_CARD_ID),
        "the rail overlay page offers to finish setting up"
    );
    assert!(guide_tab(cx), "the tab stays until the guide is finished");

    click_tab(cx, window, Page::GetStarted);
    assert_eq!(current(cx), Page::GetStarted);
    assert!(
        has(cx, window, get_started::GUIDE_ID),
        "the tab reopens the guide"
    );
}

#[gpui_kit::test]
fn tabs_and_actions_switch_pages(cx: &mut TestAppContext) {
    let window = open(cx, finished_guide(), no_sources(), FakeRailBackend::new());
    assert_eq!(shown(cx, window).as_deref(), Some("Rail overlay"));
    assert!(!guide_tab(cx), "a finished guide has no tab");

    click_tab(cx, window, Page::MapSources);
    assert_eq!(shown(cx, window).as_deref(), Some("Map sources"));

    dispatch(cx, window, ShowRailOverlay);
    assert_eq!(current(cx), Page::RailOverlay);

    dispatch(cx, window, get_started::ShowGetStarted);
    assert_eq!(
        current(cx),
        Page::GetStarted,
        "Help > Get started brings the guide back"
    );
    assert!(guide_tab(cx));
}

#[gpui_kit::test]
fn customize_is_a_sub_page_with_a_way_back(cx: &mut TestAppContext) {
    let rail_backend = FakeRailBackend::new();
    let window = open(cx, finished_guide(), no_sources(), Rc::clone(&rail_backend));

    click(cx, window, rail::CUSTOMIZE_ID);
    assert_eq!(shown(cx, window).as_deref(), Some("Customize"));
    assert!(has(cx, window, rail::CUSTOMIZE_PAGE_ID));
    cx.update_window(window.into(), |_, window, _| {
        assert!(
            window
                .find("rail-option-nimby-scale")
                .value()
                .is_some_and(|v| v.ends_with('%'))
        );
    })
    .expect("window open");

    click(cx, window, "rail-option-platforms-1");
    assert_eq!(
        rail_backend.orm_options().get("platforms"),
        Some(&serde_json::json!("height")),
        "the segmented control set the platforms"
    );

    click(cx, window, BACK_ID);
    assert_eq!(shown(cx, window).as_deref(), Some("Rail overlay"));
    assert!(!has(cx, window, rail::CUSTOMIZE_PAGE_ID));
}

#[gpui_kit::test]
fn newly_created_sources_scroll_into_view(cx: &mut TestAppContext) {
    let window = open(
        cx,
        finished_guide(),
        tracing_source(),
        FakeRailBackend::new(),
    );
    click_tab(cx, window, Page::MapSources);
    for i in 2..=6 {
        click(cx, window, "new-source");
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let card = window.find(format!("source-{i}")).bounds();
            assert!(card.bottom() <= px(WINDOW.1), "{card:?}");
        })
        .expect("open window");
    }
}

#[gpui_kit::test]
fn a_busy_rail_port_disables_copy_without_a_second_alert(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let reason = "Address already in use";
    rail.set_unavailable(Some(reason.into()));
    let notices = FakeNotices::new();
    notices.set_ports(vec![notices::PortProblem {
        server: notices::FixedServer::RailOverlay,
        port: 17854,
        reason: reason.into(),
    }]);
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 2,
    });
    let window = open_with_notices(cx, guide, no_sources(), rail, notices);
    for (page, copy, duplicate) in [
        (
            Page::GetStarted,
            get_started::COPY_ID,
            get_started::UNAVAILABLE_ID,
        ),
        (Page::RailOverlay, rail::COPY_ID, "rail-unavailable"),
    ] {
        click_tab(cx, window, page);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("notice-port-0").is_some());
            assert_eq!(window.find(copy).disabled(), Some(true));
            assert!(window.try_find(duplicate).is_none());
        })
        .expect("open window");
    }
}

#[gpui_kit::test]
fn the_port_warning_scrolls_away_with_the_source_list(cx: &mut TestAppContext) {
    use notices::seam::{FixedServer, PortProblem};
    struct Panel;
    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            PagePanel
        }
    }
    let ports = FakeNotices::new();
    ports.set_ports(vec![PortProblem {
        server: FixedServer::CartoMetro,
        port: 17972,
        reason: "Address already in use".into(),
    }]);
    cx.update(|cx| {
        gpui_kit::init(cx);
        rail::init(FakeRailBackend::new(), cx);
        crate::ui::sources::install(tracing_source(), cx);
        notices::init(ports, cx);
        get_started::init(finished_guide(), no_window, cx);
        init(no_window, cx);
        select(Page::MapSources, cx);
    });
    let window = cx.open_window(size(px(PANEL_MIN_WIDTH), px(400.)), |window, cx| {
        Root::new(cx.new(|_| Panel), window, cx)
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let id = "notice-port-0";
        let before = window.find(id).bounds().top();
        window.scroll(
            id,
            gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
            cx,
        );
        assert!(window.find(id).bounds().top() < before);
    })
    .expect("open window");
}

#[gpui_kit::test]
fn the_sources_tab_counts_problems_and_the_inspector_fixes_the_selected_map(
    cx: &mut TestAppContext,
) {
    let sources = tracing_source();
    let window = open(
        cx,
        finished_guide(),
        Rc::clone(&sources),
        FakeRailBackend::new(),
    );
    assert!(
        has(cx, window, "workspace-badge-1"),
        "one map has a problem"
    );

    click_tab(cx, window, Page::MapSources);
    assert!(!has(cx, window, INSPECTOR_ID), "no map is selected yet");

    click(cx, window, "layer-name-1-2");
    assert_eq!(
        label(cx, window, INSPECTOR_NAME_ID).as_deref(),
        Some("Station plans")
    );
    assert_eq!(
        label(cx, window, INSPECTOR_PROBLEM_ID).as_deref(),
        Some("File not found. Choose the file at its new location to keep this map’s settings.")
    );
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("inspector-opacity-2").value(), Some("80%"));
    })
    .expect("window open");
    click(cx, window, INSPECTOR_FIX_ID);
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert_eq!(sources.calls(), Vec::<Call>::new());
    assert!(has(cx, window, INSPECTOR_PROBLEM_ID));
    let dir = tempfile::tempdir().expect("temporary map folder");
    let wrong = dir.path().join("station-plans.pdf");
    click(cx, window, INSPECTOR_FIX_ID);
    cx.simulate_path_prompt_response(|_| Some(vec![wrong]));
    cx.run_until_parked();
    assert!(
        label(cx, window, INSPECTOR_PROBLEM_ID)
            .is_some_and(|message| message.contains("station-plans.pdf"))
    );
    let path = dir.path().join("station-plans.geojson");
    std::fs::write(&path, r#"{"type":"Point","coordinates":[10.75,59.91]}"#).expect("write map");
    click(cx, window, INSPECTOR_FIX_ID);
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    assert_eq!(sources.calls(), vec![Call::RelinkFile(1, 2, path)]);
    assert!(has(cx, window, INSPECTOR_ID));
    assert!(!has(cx, window, INSPECTOR_PROBLEM_ID));
    assert!(!has(cx, window, "workspace-badge-1"));
    cx.update(|cx| cx.set_reduce_motion(true));
    click(cx, window, "inspector-remove");
    assert!(!sources.calls().contains(&Call::RemoveLayer(1, 2)));
    click(cx, window, "cancel");
    assert!(!sources.calls().contains(&Call::RemoveLayer(1, 2)));
    click(cx, window, "inspector-remove");
    click(cx, window, "ok");
    assert!(sources.calls().contains(&Call::RemoveLayer(1, 2)));
    assert!(
        !has(cx, window, INSPECTOR_ID),
        "the removed map's inspector closes"
    );
    assert!(!has(cx, window, "workspace-badge-1"));
}

#[gpui_kit::test]
fn renaming_a_source_and_a_layer_updates_the_inspector(cx: &mut TestAppContext) {
    let sources = tracing_source();
    let window = open(
        cx,
        finished_guide(),
        sources.clone(),
        FakeRailBackend::new(),
    );
    click_tab(cx, window, Page::MapSources);
    click(cx, window, "layer-name-1-1");
    cx.update(|cx| cx.set_reduce_motion(true));
    for (button, name) in [
        ("source-more-1", "Old Oslo"),
        ("inspector-rename", "Station survey"),
    ] {
        click(cx, window, button);
        if button == "source-more-1" {
            cx.update_window(window.into(), |_, window, cx| {
                window.within("popup-menu").click(0_usize, cx);
            })
            .expect("open window");
            cx.run_until_parked();
        }
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("rename-input", cx);
            window.press("secondary-a", cx);
            window.press("backspace", cx);
            window.within("dialog").click("ok", cx);
            window.render_frame(cx);
            assert!(window.try_find("rename-required").is_some());
            window.click("rename-input", cx);
            window.input(name, cx);
            window.within("dialog").click("ok", cx);
        })
        .expect("open window");
        cx.run_until_parked();
    }
    assert_eq!(
        sources.calls(),
        vec![
            Call::RenameSource(1, "Old Oslo".into()),
            Call::RenameLayer(1, 1, "Station survey".into())
        ]
    );
    assert_eq!(
        label(cx, window, INSPECTOR_NAME_ID).as_deref(),
        Some("Station survey")
    );
}

#[gpui_kit::test]
fn moving_a_map_keeps_the_inspector_on_the_destination(cx: &mut TestAppContext) {
    let sources = tracing_source();
    let window = open(
        cx,
        finished_guide(),
        sources.clone(),
        FakeRailBackend::new(),
    );
    click_tab(cx, window, Page::MapSources);
    click(cx, window, "new-source");
    click(cx, window, "layer-name-1-1");
    cx.update(|cx| cx.set_reduce_motion(true));
    click(cx, window, "inspector-move-to");
    assert!(!has(cx, window, "move-to-1"));
    assert_eq!(
        label(cx, window, "move-to-2"),
        Some(sources.snapshot().sources[1].name.clone())
    );
    click(cx, window, "move-to-2");
    let snapshot = sources.snapshot();
    assert_eq!(snapshot.sources[0].layers.len(), 1);
    assert_eq!(snapshot.sources[1].layers[0].name, "Oslo 1938 survey");
    click(cx, window, "inspector-remove");
    click(cx, window, "ok");
    assert_eq!(sources.calls().last(), Some(&Call::RemoveLayer(2, 0)));
    let after = sources.snapshot();
    let empty = after
        .source(2)
        .expect("only explicit deletion retires a source");
    assert_eq!(empty.tilejson_url, snapshot.sources[1].tilejson_url);
    assert_eq!(empty.layers.len(), 0);
}

#[gpui_kit::test]
fn the_panel_hides_and_comes_back_with_a_page(cx: &mut TestAppContext) {
    let window = open(cx, finished_guide(), no_sources(), FakeRailBackend::new());
    assert!(cx.update(|cx| panel_open(cx)));
    dispatch(cx, window, TogglePanel);
    assert!(!cx.update(|cx| panel_open(cx)));
    dispatch(cx, window, ShowMapSources);
    assert!(
        cx.update(|cx| panel_open(cx)),
        "picking a page shows the panel"
    );
}

#[gpui_kit::test]
fn guide_actions_reveal_the_panel_and_poll_only_while_visible(cx: &mut TestAppContext) {
    let window = open(
        cx,
        FakeGetStarted::first_run(),
        no_sources(),
        FakeRailBackend::new(),
    );
    dispatch(cx, window, ShowMapSources);
    dispatch(cx, window, TogglePanel);
    dispatch(cx, window, crate::ui::help::ShowAddInNimby);
    assert_eq!(current(cx), Page::GetStarted);
    assert!(has(cx, window, get_started::CHECK_ID));
    dispatch(cx, window, ShowMapSources);
    assert!(!has(cx, window, get_started::CHECK_ID));
    cx.executor()
        .advance_clock(get_started::model::CHECK_PATIENCE);
    cx.run_until_parked();
    assert!(!cx.update(|cx| {
        get_started::state(cx)
            .expect("guide state")
            .read(cx)
            .waited()
    }));
    dispatch(cx, window, get_started::ShowGetStarted);
    assert!(has(cx, window, get_started::CHECK_ID));
}
