//! Get started driven through its elements, over fake backends.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    App, AppContext, Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window,
    WindowHandle, div, px, size,
};

use super::seam::fake::FakeGetStarted;
use super::seam::{GetStartedBackend, Progress};
use super::*;
use crate::ui::help::ShowAddInNimby;
use crate::ui::notices::{self, RailNotices, seam::fake::FakeNotices};
use crate::ui::rail::seam::fake::FakeRailBackend;
use crate::ui::rail::{self, OrmActivity, RailBackend, RailSection, indexed_id};
use crate::ui::settings::model::{LaunchOs, LaunchSetup};

const WINDOW_WIDTH: f32 = 360.0;
const WINDOW_HEIGHT: f32 = 2400.0;
const SPEED_CARD: usize = 1;
/// Step 3's numbered line naming Data format.
const DATA_FORMAT_LINE: usize = 4;

thread_local! {
    static MAIN_WINDOW_SHOWN: Cell<usize> = const { Cell::new(0) };
}

fn show_main_window(_: &mut App) {
    MAIN_WINDOW_SHOWN.with(|shown| shown.set(shown.get() + 1));
}

/// The main window's panel: the guide while it's open, else the Rail overlay
/// page's notices and section.
struct Sidebar;

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = div().size_full().p(px(16.0));
        if is_active(cx) {
            sidebar.child(GetStarted)
        } else {
            sidebar.child(RailNotices).child(RailSection)
        }
    }
}

fn open(
    cx: &mut TestAppContext,
    guide: Rc<FakeGetStarted>,
    rail_backend: Rc<FakeRailBackend>,
) -> WindowHandle<Root> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        rail::init(rail_backend, cx);
        notices::init(FakeNotices::new(), cx);
        init(guide, show_main_window, cx);
    });
    let window = cx.open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
        let sidebar = cx.new(|_| Sidebar);
        Root::new(sidebar, window, cx)
    });
    cx.run_until_parked();
    window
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

/// Reads the window after a fresh frame.
fn read<T>(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    f: impl FnOnce(&mut Window) -> T,
) -> T {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        f(window)
    })
    .expect("the window is open")
}

fn label(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    let id = id.into();
    read(cx, window, |window| {
        window
            .try_find(id)
            .and_then(|found| found.label().map(str::to_owned))
    })
}

fn present(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    let id = id.into();
    read(cx, window, |window| window.try_find(id).is_some())
}

/// Which step bodies are open.
fn open_bodies(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Vec<u8> {
    GetStartedStep::numbered()
        .map(GetStartedStep::index)
        .filter(|index| present(cx, window, indexed_id(BODY_ID, usize::from(*index))))
        .collect()
}

fn activity(query: &str, tilejson: bool, tile: bool, failed: bool) -> OrmActivity {
    let now = SystemTime::now();
    OrmActivity {
        query: Some(query.to_owned()),
        view: "orm".to_owned(),
        last_tilejson: tilejson.then_some(now),
        last_tile: tile.then_some(now),
        last_failed: failed,
    }
}

/// Opens the guide at step 3 after copying the Speed link, and returns that
/// link's query.
fn at_step_three(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    rail: &FakeRailBackend,
) -> String {
    click(cx, window, START_ID);
    click(cx, window, indexed_id(PRESET_ID, SPEED_CARD));
    click(cx, window, NEXT_ID);
    click(cx, window, COPY_ID);
    click(cx, window, NEXT_ID);
    rail.orm_links()
        .last()
        .expect("the link was copied")
        .query
        .clone()
}

#[gpui_kit::test]
fn choosing_dark_colours_moves_the_selection(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    click(cx, window, START_ID);
    let selected = |cx: &mut TestAppContext, index| {
        read(cx, window, |window| {
            window
                .find(indexed_id(super::view::COLOURS_ID, index))
                .checked()
        })
    };
    assert_eq!(selected(cx, 0), Some(true));
    click(cx, window, indexed_id(super::view::COLOURS_ID, 1));
    assert_eq!(selected(cx, 0), Some(false));
    assert_eq!(selected(cx, 1), Some(true));
    assert_eq!(rail.orm_options()[rail::model::THEME_KEY], "dark");
}

#[gpui_kit::test]
fn a_first_run_shows_each_step(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    let rail = FakeRailBackend::new();
    let window = open(cx, Rc::clone(&guide), Rc::clone(&rail));

    assert!(cx.update(|cx| is_active(cx)), "a first run opens the guide");
    assert!(present(cx, window, WELCOME_ID));
    assert!(
        !present(cx, window, rail::COPY_ID),
        "the guide replaces the sidebar"
    );

    click(cx, window, START_ID);
    assert!(!present(cx, window, WELCOME_ID));
    for step in GetStartedStep::numbered() {
        let index = usize::from(step.index());
        assert_eq!(
            label(cx, window, indexed_id(STEP_ID, index)).as_deref(),
            Some(title(step)),
            "every step is listed"
        );
    }
    assert_eq!(open_bodies(cx, window), vec![1]);

    click(cx, window, indexed_id(PRESET_ID, SPEED_CARD));
    click(cx, window, NEXT_ID);
    assert_eq!(open_bodies(cx, window), vec![2]);
    assert_eq!(label(cx, window, NAME_ID).as_deref(), Some("ORM Speed"));

    click(cx, window, COPY_ID);
    let copied = rail.orm_links();
    assert_eq!(copied.len(), 1, "the copy goes through the rail overlay");
    let url = rail::model::link_url(&copied[0].query);
    assert_eq!(label(cx, window, COPY_ID).as_deref(), Some(copy::COPIED));
    assert_eq!(
        read(cx, window, |window| window
            .find(LINK_ID)
            .value()
            .map(str::to_owned)),
        Some(url.clone()),
        "the link stays in a selectable field"
    );
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(url)
    );

    click(cx, window, NEXT_ID);
    assert_eq!(open_bodies(cx, window), vec![3]);
    assert!(present(cx, window, CHECK_ID));
    click(cx, window, NEXT_ID);
    assert_eq!(open_bodies(cx, window), vec![4]);
    assert!(present(cx, window, TRAY_ID));
    assert!(
        present(cx, window, "launch-options"),
        "Windows gets the launch options"
    );
    click(cx, window, NEXT_ID);
    assert_eq!(open_bodies(cx, window), vec![5]);

    click(cx, window, ACKNOWLEDGE_ID);
    click(cx, window, FINISH_ID);
    assert!(!cx.update(|cx| is_active(cx)), "Finish closes the guide");
    assert!(present(cx, window, rail::COPY_ID));
    let saves = guide.saves();
    assert_eq!(
        saves.iter().map(|save| save.step).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5, 5],
        "each step is saved as it opens"
    );
    assert_eq!(saves.last().map(|save| save.done), Some(true));
}

#[gpui_kit::test]
fn skipped_steps_can_be_revisited_and_completed(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    click(cx, window, START_ID);
    click(cx, window, NEXT_ID);
    click(cx, window, NEXT_ID);
    click(cx, window, NEXT_ID);
    let check = |cx: &mut TestAppContext, status: &str| {
        for step in [GetStartedStep::CopyLink, GetStartedStep::AddInNimby] {
            assert_eq!(
                label(cx, window, indexed_id(STEP_ID, usize::from(step.index()))),
                Some(format!("{}. {status}", title(step)))
            );
        }
    };
    check(cx, copy::SKIPPED);

    click(cx, window, indexed_id(STEP_ID, 2));
    click(cx, window, COPY_ID);
    click(cx, window, NEXT_ID);
    let query = &rail.orm_links()[0].query;
    rail.set_activity(vec![activity(query, true, true, false)]);
    cx.update(rail::refresh);
    cx.run_until_parked();
    click(cx, window, NEXT_ID);
    check(cx, copy::COMPLETED);
}

#[gpui_kit::test]
fn step_three_names_every_control_in_the_game(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    at_step_three(cx, window, &rail);

    let line = |cx: &mut TestAppContext, number| {
        label(cx, window, indexed_id(ADD_LINE_ID, number)).unwrap_or_default()
    };
    assert_eq!(line(cx, 1), "Open Map options > Sources.");
    assert_eq!(line(cx, 2), "New source: name it ORM Speed.");
    assert_eq!(
        line(cx, 3),
        "Origin: choose HTTP, then paste the link in URL."
    );
    assert_eq!(
        line(cx, DATA_FORMAT_LINE),
        "Data format: choose Generic raster."
    );
    assert_eq!(line(cx, 5), "Click Create and tick the new source.");
}

#[gpui_kit::test]
fn help_opens_step_three_and_the_main_window(cx: &mut TestAppContext) {
    let progress = Progress {
        done: true,
        step: 5,
    };
    let guide = FakeGetStarted::first_run();
    guide.set_progress(progress);
    let window = open(cx, guide, FakeRailBackend::new());
    assert!(
        !cx.update(|cx| is_active(cx)),
        "a finished guide stays closed"
    );
    let shown = MAIN_WINDOW_SHOWN.with(Cell::get);

    cx.update(|cx| cx.dispatch_action(&ShowAddInNimby));
    cx.run_until_parked();

    assert!(cx.update(|cx| is_active(cx)));
    assert_eq!(open_bodies(cx, window), vec![3]);
    assert!(
        label(cx, window, indexed_id(ADD_LINE_ID, DATA_FORMAT_LINE))
            .is_some_and(|line| line.contains("Generic raster"))
    );
    assert_eq!(MAIN_WINDOW_SHOWN.with(Cell::get), shown + 1);
}

#[gpui_kit::test]
fn the_live_check_reports_what_nimby_rails_did(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    let query = at_step_three(cx, window, &rail);
    assert_eq!(
        label(cx, window, CHECK_ID).as_deref(),
        Some(copy::CHECK_WAITING)
    );
    assert_eq!(
        label(cx, window, NEXT_ID).as_deref(),
        Some(copy::SKIP_CHECK_LABEL)
    );

    rail.set_activity(vec![activity(&query, true, false, false)]);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(
        label(cx, window, CHECK_ID).as_deref(),
        Some(copy::CHECK_OPENED)
    );

    rail.set_activity(vec![activity(&query, true, true, false)]);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(
        label(cx, window, CHECK_ID).as_deref(),
        Some(copy::CHECK_LOADING)
    );
    assert_eq!(
        label(cx, window, NEXT_ID).as_deref(),
        Some(copy::NEXT_LABEL)
    );

    rail.set_activity(vec![activity(&query, true, true, true)]);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(
        label(cx, window, CHECK_ID).as_deref(),
        Some(copy::CHECK_FAILING)
    );
    assert!(
        present(cx, window, CHECK_REPORT_ID),
        "a failing link offers a report"
    );
}

#[gpui_kit::test]
fn after_two_quiet_minutes_the_check_lists_what_to_look_at(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    at_step_three(cx, window, &rail);
    rail.set_activity(vec![activity("tracks=gauge", true, true, false)]);

    cx.executor()
        .advance_clock(model::CHECK_PATIENCE + Duration::from_secs(2));
    cx.run_until_parked();

    assert_eq!(
        label(cx, window, CHECK_ID).as_deref(),
        Some(copy::CHECK_NOTHING),
        "another link's tiles don't count"
    );
    for (index, item) in copy::CHECK_NOTHING_LIST.iter().enumerate() {
        assert_eq!(
            label(cx, window, indexed_id(CHECK_ITEM_ID, index)).as_deref(),
            Some(*item)
        );
    }
}

#[gpui_kit::test]
fn finish_waits_for_the_acknowledgement(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 5,
    });
    let window = open(cx, Rc::clone(&guide), FakeRailBackend::new());
    assert_eq!(
        open_bodies(cx, window),
        vec![5],
        "the guide resumes where it was left"
    );

    click(cx, window, FINISH_ID);
    assert!(cx.update(|cx| is_active(cx)));
    click(cx, window, CRASH_REPORTS_ID);
    assert!(
        !guide.crash_reporting(),
        "the switch turns crash reports off"
    );
    click(cx, window, ACKNOWLEDGE_ID);
    click(cx, window, FINISH_ID);
    assert!(!cx.update(|cx| is_active(cx)));
    assert_eq!(
        guide.progress(),
        Progress {
            done: true,
            step: 5
        }
    );
}

#[gpui_kit::test]
fn the_banner_shows_once(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::existing_user();
    let window = open(cx, Rc::clone(&guide), FakeRailBackend::new());
    assert!(
        !cx.update(|cx| is_active(cx)),
        "an old install isn't sent through the guide"
    );
    assert_eq!(
        label(cx, window, BANNER_ID),
        Some(format!("{}. {}", copy::BANNER_TITLE, copy::BANNER_TEXT))
    );

    click(cx, window, BANNER_DISMISS_ID);
    assert!(!present(cx, window, BANNER_ID));
    assert!(guide.banner_dismissed());

    cx.update(|cx| {
        init(
            Rc::clone(&guide) as Rc<dyn GetStartedBackend>,
            show_main_window,
            cx,
        );
    });
    assert!(
        !present(cx, window, BANNER_ID),
        "a later start shows no banner"
    );
}

#[gpui_kit::test]
fn the_banner_can_start_the_tour(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::existing_user();
    let window = open(cx, Rc::clone(&guide), FakeRailBackend::new());
    click(cx, window, TAKE_TOUR_ID);
    assert!(cx.update(|cx| is_active(cx)));
    assert!(present(cx, window, WELCOME_ID));
    assert!(guide.banner_dismissed(), "the tour also retires the banner");
}

#[gpui_kit::test]
fn skipping_leaves_a_card_to_finish_later(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    let window = open(cx, Rc::clone(&guide), FakeRailBackend::new());
    click(cx, window, START_ID);
    click(cx, window, SKIP_ID);
    assert!(!cx.update(|cx| is_active(cx)));
    assert!(present(cx, window, FINISH_CARD_ID));

    click(cx, window, CONTINUE_ID);
    assert_eq!(
        open_bodies(cx, window),
        vec![1],
        "Continue goes back to the same step"
    );

    click(cx, window, SKIP_ID);
    click(cx, window, CARD_DISMISS_ID);
    assert!(!present(cx, window, FINISH_CARD_ID));
    assert!(guide.progress().done, "a dismissed card stays dismissed");
}

#[gpui_kit::test]
fn keep_running_speaks_to_each_computer(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 4,
    });
    guide.set_launch(LaunchSetup {
        os: LaunchOs::MacOs,
        launch_options: None,
        nimby_detected: false,
    });
    let window = open(cx, Rc::clone(&guide), FakeRailBackend::new());
    assert_eq!(
        label(cx, window, TRAY_ID).as_deref(),
        Some(copy::KEEP_MENU_BAR)
    );
    assert_eq!(
        label(cx, window, format!("{LAUNCH_ID}-mac")).as_deref(),
        Some(copy::LAUNCH_MAC)
    );
    assert!(!present(cx, window, NO_TRAY_ID));

    guide.set_launch(LaunchSetup {
        os: LaunchOs::Linux,
        launch_options: Some(
            "\"/home/sam/.config/io.sorlie.turnout/launch-nimby.sh\" %command%".to_owned(),
        ),
        nimby_detected: true,
    });
    guide.set_tray_shown(false);
    assert_eq!(label(cx, window, TRAY_ID).as_deref(), Some(copy::KEEP_TRAY));
    assert_eq!(
        label(cx, window, NO_TRAY_ID).as_deref(),
        Some(copy::NO_TRAY)
    );
}

#[gpui_kit::test]
fn a_copy_is_refused_while_the_overlay_cannot_draw(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    rail.set_unavailable(Some("No Vulkan driver was found.".to_owned()));
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    click(cx, window, START_ID);
    click(cx, window, NEXT_ID);
    assert!(
        label(cx, window, UNAVAILABLE_ID).is_some_and(|text| text.contains("No Vulkan driver"))
    );
    click(cx, window, COPY_ID);
    assert_eq!(rail.orm_links(), Vec::new());
    assert_ne!(label(cx, window, COPY_ID).as_deref(), Some(copy::COPIED));
}

#[gpui_kit::test]
fn unfinished_progress_wins_over_saved_orm_options(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::existing_user();
    guide.set_progress(Progress {
        done: false,
        step: 2,
    });
    let window = open(cx, guide, FakeRailBackend::new());
    assert!(present(cx, window, COPY_ID));
}

#[gpui_kit::test]
fn changing_presets_updates_the_link_before_copying(cx: &mut TestAppContext) {
    let rail = FakeRailBackend::new();
    let window = open(cx, FakeGetStarted::first_run(), Rc::clone(&rail));
    at_step_three(cx, window, &rail);
    click(cx, window, indexed_id(STEP_ID, 1));
    click(cx, window, indexed_id(PRESET_ID, 2));
    click(cx, window, NEXT_ID);
    assert_eq!(label(cx, window, NAME_ID).as_deref(), Some("ORM Signals"));
    assert_ne!(label(cx, window, COPY_ID).as_deref(), Some(copy::COPIED));
    let displayed = read(cx, window, |w| w.find(LINK_ID).value().map(str::to_owned));
    click(cx, window, COPY_ID);
    assert_eq!(displayed, cx.read_from_clipboard().and_then(|i| i.text()));
}

#[gpui_kit::test]
fn failed_completion_leaves_both_finish_controls_retryable(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 5,
    });
    let window = open(cx, guide.clone(), FakeRailBackend::new());
    guide.fail_save.set(true);
    click(cx, window, ACKNOWLEDGE_ID);
    click(cx, window, FINISH_ID);
    assert!(present(cx, window, FINISH_ID));
    assert!(cx.update(|cx| has_tab(cx)));
    click(cx, window, SKIP_ID);
    click(cx, window, CARD_DISMISS_ID);
    assert!(present(cx, window, CARD_DISMISS_ID));
    assert!(cx.update(|cx| has_tab(cx)));
    guide.fail_save.set(false);
    click(cx, window, CARD_DISMISS_ID);
    assert!(!cx.update(|cx| has_tab(cx)));
}

#[gpui_kit::test]
fn guide_redraws_do_not_probe_steam(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 4,
    });
    let window = open(cx, guide.clone(), FakeRailBackend::new());
    assert!(present(cx, window, TRAY_ID));
    click(cx, window, NEXT_ID);
    assert_eq!(guide.probes.get(), 1);
}

#[gpui_kit::test]
fn guide_describes_quit_on_close(cx: &mut TestAppContext) {
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 3,
    });
    let window = open(cx, guide, FakeRailBackend::new());
    let notices = FakeNotices::new();
    notices.quit_on_close.set(true);
    cx.update(|cx| notices::init(notices, cx));
    click(cx, window, NEXT_ID);
    assert!(label(cx, window, TRAY_ID).is_some_and(|text| text.contains("quit")));
}
