//! The settings pages driven through their controls, by element id.

use std::rc::Rc;

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{px, size, AppContext, Entity, TestAppContext, WindowHandle};

use super::fake::{sample_settings, FakeSettings, SERVER_PROBLEM};
use super::model::{AppSettings, MapTheme};
use super::{SettingsCategory, SettingsPages, TYPING_PAUSE};

const WINDOW_WIDTH: f32 = 900.0;
const WINDOW_HEIGHT: f32 = 900.0;
const OVERPASS: &str = "https://overpass.example.org/api/interpreter";

struct Fixture {
    backend: Rc<FakeSettings>,
    window: WindowHandle<Root>,
    pages: Entity<SettingsPages>,
}

fn open(cx: &mut TestAppContext, settings: AppSettings) -> Fixture {
    cx.update(gpui_kit::init);
    let backend = Rc::new(FakeSettings::new(settings));
    open_backend(cx, backend)
}

fn open_backend(cx: &mut TestAppContext, backend: Rc<FakeSettings>) -> Fixture {
    let seam = Rc::clone(&backend);
    let mut pages = None;
    let window = cx.open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
        let view = cx.new(|cx| SettingsPages::new(seam, window, cx));
        pages = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.run_until_parked();
    Fixture {
        backend,
        window,
        pages: pages.expect("the window built the pages"),
    }
}

impl Fixture {
    fn show(&self, category: SettingsCategory, cx: &mut TestAppContext) {
        self.pages
            .update(cx, |pages, cx| pages.set_category(category, cx));
        cx.update_window(self.window.into(), |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
    }

    fn click(&self, id: impl Into<gpui_kit::ElementId>, cx: &mut TestAppContext) {
        let id = id.into();
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }

    fn pick_theme(&self, key: &str, cx: &mut TestAppContext) {
        self.click("map-theme", cx);
        cx.update_window(self.window.into(), |_, window, cx| {
            window.press(key, cx);
            window.press("enter", cx);
        })
        .expect("the theme menu is open");
        cx.run_until_parked();
    }

    /// Replaces the text of the input `id` the way a user does.
    fn retype(&self, id: &'static str, text: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
            window.press("secondary-a", cx);
            window.press("backspace", cx);
            if !text.is_empty() {
                window.input(text, cx);
            }
        })
        .expect("the window is open");
    }

    fn has(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .expect("the window is open")
    }

    fn last_save(&self) -> AppSettings {
        self.backend
            .saves()
            .last()
            .cloned()
            .expect("a change was saved")
    }

    fn pause_typing(cx: &mut TestAppContext) {
        cx.executor().advance_clock(TYPING_PAUSE);
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn every_page_renders_and_looking_saves_nothing(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    for category in SettingsCategory::ALL {
        fixture.show(category, cx);
    }
    assert_eq!(fixture.backend.saves(), Vec::<AppSettings>::new());
}

#[gpui_kit::test]
fn keep_running_can_be_disabled_in_general(cx: &mut TestAppContext) {
    let fixture = open(cx, AppSettings::default());
    fixture.show(SettingsCategory::General, cx);
    fixture.click("keep-running", cx);
    assert!(!fixture.backend.settings_for_reopen().keep_running);
    fixture.click("keep-running", cx);
    assert!(fixture.backend.settings_for_reopen().keep_running);
}

#[gpui_kit::test]
fn settings_round_trip_through_every_control(cx: &mut TestAppContext) {
    let original = sample_settings();
    let fixture = open(cx, original.clone());

    fixture.show(SettingsCategory::Privacy, cx);
    fixture.click("crash-reporting", cx);
    let flipped = AppSettings {
        crash_reporting: !original.crash_reporting,
        ..original.clone()
    };
    assert_eq!(
        fixture.last_save(),
        flipped,
        "only the switched setting changes"
    );
    fixture.click("crash-reporting", cx);
    assert_eq!(fixture.last_save(), original);

    fixture.show(SettingsCategory::General, cx);
    fixture.pick_theme("up", cx);
    assert_eq!(fixture.last_save().map_theme, MapTheme::Light);
    fixture.pick_theme("down", cx);
    assert_eq!(fixture.last_save(), original);

    fixture.show(SettingsCategory::MapData, cx);
    fixture.click("apple-auto-refresh", cx);
    assert!(fixture.last_save().apple.auto_refresh);
    assert!(
        !fixture.has("apple-access-key", cx),
        "the key fields hide while Turnout fetches the key"
    );
    fixture.click("apple-auto-refresh", cx);
    assert_eq!(fixture.last_save(), original);

    let reopened = open(cx, fixture.backend.settings_for_reopen());
    assert_eq!(
        reopened
            .pages
            .read_with(cx, |pages, _| pages.settings().clone()),
        original
    );
}

#[gpui_kit::test]
fn manual_apple_inputs_expose_their_row_titles(cx: &mut TestAppContext) {
    let fixture = open(cx, AppSettings::default());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.click("apple-auto-refresh", cx);
    cx.update_window(fixture.window.into(), |_, window, cx| {
        window.render_frame(cx);
        for (id, title) in [
            ("apple-access-key", "Access key"),
            ("apple-map-version", "Map version"),
            ("apple-satellite-version", "Satellite version"),
        ] {
            let input = window.find(id);
            assert_eq!(input.role(), Some(gpui_kit::Role::TextInput));
            assert_eq!(input.label(), Some(title));
        }
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn a_typed_setting_is_saved_after_a_pause(cx: &mut TestAppContext) {
    let original = sample_settings();
    let fixture = open(cx, original.clone());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.retype("apple-map-version", "10600", cx);
    cx.run_until_parked();
    assert!(
        fixture.backend.saves().is_empty(),
        "nothing is saved mid-typing"
    );
    Fixture::pause_typing(cx);
    assert_eq!(fixture.backend.saves().len(), 1);
    assert_eq!(
        fixture.last_save().apple.map_version.as_deref(),
        Some("10600")
    );
    fixture.retype("apple-map-version", "10517", cx);
    Fixture::pause_typing(cx);
    assert_eq!(fixture.last_save(), original);
}

#[gpui_kit::test]
fn a_bad_address_cannot_leak_into_other_saves(cx: &mut TestAppContext) {
    let fixture = open(cx, AppSettings::default());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.retype("orm-base-url", "not a url", cx);
    fixture.click("apple-auto-refresh", cx);
    assert_eq!(fixture.last_save().orm_base_url, None);
    Fixture::pause_typing(cx);
    assert!(fixture.has("orm-base-problem", cx));
    fixture.retype("orm-base-url", FakeSettings::WORKING_SERVER, cx);
    Fixture::pause_typing(cx);
    assert!(fixture.has("orm-base-works", cx));
    assert_eq!(
        fixture.last_save().orm_base_url.as_deref(),
        Some(FakeSettings::WORKING_SERVER)
    );
}

#[gpui_kit::test]
fn the_server_address_is_checked_after_typing(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::MapData, cx);
    assert!(
        fixture.has("orm-base-works", cx),
        "the saved server is checked on open"
    );

    fixture.retype("orm-base-url", OVERPASS, cx);
    assert!(
        !fixture.has("orm-base-works", cx),
        "an edit clears the old result"
    );
    Fixture::pause_typing(cx);
    assert_eq!(
        fixture.backend.saves().len(),
        0,
        "an invalid address isn't saved"
    );
    assert!(fixture.has("orm-base-problem", cx));
    let problem = fixture
        .pages
        .read_with(cx, |pages, _| pages.server_check.clone());
    assert_eq!(
        problem,
        super::model::ServerCheck::Problem(SERVER_PROBLEM.to_owned())
    );

    fixture.retype("orm-base-url", "", cx);
    Fixture::pause_typing(cx);
    assert_eq!(
        fixture.last_save().orm_base_url,
        None,
        "an empty field is the default server"
    );
    assert!(!fixture.has("orm-base-problem", cx));
    assert!(!fixture.has("orm-base-works", cx));
}

#[gpui_kit::test]
fn a_new_graphics_card_asks_for_a_restart(cx: &mut TestAppContext) {
    let original = sample_settings();
    let fixture = open(cx, original.clone());
    fixture.show(SettingsCategory::GraphicsCard, cx);
    assert!(!fixture.has("gpu-restart-now", cx));

    fixture.click("gpu-automatic", cx);
    assert_eq!(fixture.last_save().gpu_adapter, None);
    assert!(fixture.has("gpu-restart-now", cx));

    fixture.click(("gpu", 1_usize), cx);
    assert_eq!(fixture.last_save(), original);
    assert!(
        !fixture.has("gpu-restart-now", cx),
        "back on the running card"
    );
}

#[gpui_kit::test]
fn fetching_an_apple_key_shows_the_new_values(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.click("apple-refresh-now", cx);
    assert!(fixture.has("apple-refreshed", cx));
    let shown = cx
        .update_window(fixture.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("apple-map-version").value().map(str::to_owned)
        })
        .expect("the window is open");
    assert_eq!(shown.as_deref(), Some("10518"));
    let held = fixture
        .pages
        .read_with(cx, |pages, _| pages.settings().apple.clone());
    assert_eq!(held.map_version.as_deref(), Some("10518"));
    assert_eq!(held.satellite_version.as_deref(), Some("10221"));
}

#[gpui_kit::test]
fn the_launch_options_copy_exactly(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::StartWithNimby, cx);
    cx.run_until_parked();
    assert!(fixture.has("nimby-detected", cx));
    fixture.click("copy-launch-options", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some(
            r#"cmd /c start "" "C:\Program Files\Turnout\turnout-tauri.exe" & start "" %COMMAND%"#
        )
    );
    assert!(fixture.has("launch-options-copied", cx));
}

#[gpui_kit::test]
fn map_data_holds_the_server_and_apple_maps_groups(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::MapData, cx);
    assert!(fixture.has(super::pages::SERVER_ID, cx));
    assert!(fixture.has(super::pages::APPLE_ID, cx));
    assert!(fixture.has("orm-base-url", cx));
    assert!(fixture.has("apple-auto-refresh", cx));
}

#[gpui_kit::test]
fn the_general_page_shows_the_updaters_section(cx: &mut TestAppContext) {
    use super::updates::{ExampleUpdates, CHECK_NOW_ID, TOGGLE_ID};
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::General, cx);
    assert!(fixture.has(super::pages::UPDATES_ID, cx));
    assert!(!fixture.has(TOGGLE_ID, cx));
    let section = cx.new(|_| ExampleUpdates {
        enabled: true,
        checked: false,
    });
    fixture.pages.update(cx, |pages, cx| {
        pages.set_updates_section(section.clone().into(), cx);
    });
    fixture.click(TOGGLE_ID, cx);
    assert!(!section.read_with(cx, |state, _| state.enabled));
    fixture.click(CHECK_NOW_ID, cx);
    assert!(fixture.has("up-to-date", cx));
    assert_eq!(fixture.backend.saves(), Vec::<AppSettings>::new());
}

#[gpui_kit::test]
fn automatic_refresh_shows_errors_and_reloads_the_saved_apple_key(cx: &mut TestAppContext) {
    use super::{AppleRefreshResult, SettingsBackend};
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.click("apple-auto-refresh", cx);
    cx.update(|cx| cx.set_global(AppleRefreshResult(Err("Service unavailable".into()))));
    assert!(fixture.has("apple-refresh-failed", cx));
    futures::executor::block_on(fixture.backend.refresh_apple_key()).expect("fake refresh");
    cx.update(|cx| cx.set_global(AppleRefreshResult(Ok(()))));
    assert!(fixture.has("apple-refreshed", cx));
    fixture.click("apple-auto-refresh", cx);
    assert_eq!(
        fixture.last_save().apple.map_version.as_deref(),
        Some("10518")
    );
}

#[gpui_kit::test]
fn closing_settings_does_not_flush_an_unchecked_server(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.retype("orm-base-url", OVERPASS, cx);
    cx.run_until_parked();
    let backend = fixture.backend.clone();
    cx.update_window(fixture.window.into(), |_, w, _| w.remove_window())
        .expect("the window is open");
    drop(fixture);
    cx.run_until_parked();
    let reopened = open_backend(cx, backend);
    assert_eq!(
        reopened
            .pages
            .read_with(cx, |p, _| p.settings().orm_base_url.clone())
            .as_deref(),
        sample_settings().orm_base_url.as_deref()
    );
}

#[gpui_kit::test]
fn reopening_settings_still_requires_a_gpu_restart(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::GraphicsCard, cx);
    fixture.click("gpu-automatic", cx);
    cx.update_window(fixture.window.into(), |_, w, _| w.remove_window())
        .expect("the window is open");
    let reopened = open_backend(cx, fixture.backend);
    reopened.show(SettingsCategory::GraphicsCard, cx);
    assert!(reopened.has("gpu-restart-now", cx));
}

#[gpui_kit::test]
fn a_theme_change_keeps_an_external_privacy_opt_out(cx: &mut TestAppContext) {
    use crate::ui::get_started::{self, seam::fake::FakeGetStarted, GetStarted, Progress};

    struct Tour;
    impl gpui_kit::Render for Tour {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            GetStarted
        }
    }

    let fixture = open(cx, AppSettings::default());
    let guide = FakeGetStarted::first_run();
    guide.set_progress(Progress {
        done: false,
        step: 5,
    });
    cx.update(|cx| get_started::init(guide, |_| {}, cx));
    let tour = cx.open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
        Root::new(cx.new(|_| Tour), window, cx)
    });
    cx.update_window(tour.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(get_started::CRASH_REPORTS_ID, cx);
    })
    .expect("guide is open");
    cx.run_until_parked();
    // Both fakes model separate seams on the same store.
    let mut external = fixture.backend.settings_for_reopen();
    external.crash_reporting = false;
    drop(super::SettingsBackend::save_settings(
        &*fixture.backend,
        &AppSettings::default(),
        &external,
    ));
    fixture.show(SettingsCategory::General, cx);
    fixture.pick_theme("up", cx);
    assert!(!fixture.backend.settings_for_reopen().crash_reporting);
    assert!(!fixture
        .pages
        .read_with(cx, |p, _| p.settings().crash_reporting));
    fixture.show(SettingsCategory::Privacy, cx);
    fixture.click("crash-reporting", cx);
    assert!(cx.update(|cx| {
        get_started::state(cx)
            .expect("guide")
            .read(cx)
            .crash_reporting()
    }));
}

#[gpui_kit::test]
fn editing_clears_the_previous_save_indicator(cx: &mut TestAppContext) {
    let fixture = open(cx, sample_settings());
    fixture.show(SettingsCategory::MapData, cx);
    fixture.retype("apple-map-version", "10600", cx);
    Fixture::pause_typing(cx);
    assert!(fixture.has("settings-saved", cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    assert!(!fixture.has("settings-saved", cx));
    fixture.retype("apple-map-version", "10601", cx);
    cx.run_until_parked();
    assert!(!fixture.has("settings-saved", cx));
}
