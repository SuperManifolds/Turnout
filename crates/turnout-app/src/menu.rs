//! The application menu: native on macOS, drawn by gpui-kit's `AppMenuBar` in
//! the title bar on Windows and Linux.

use gpui_kit::component::GlobalState;
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, Window, actions};

use crate::ui::get_started::ShowGetStarted;
use crate::ui::get_started::copy::ISSUES_URL;
use crate::ui::help::{self, ShowAbout, ShowAddInNimby, ShowStartWithNimby, WIKI_URL};
use crate::ui::notices::{ChooseGraphicsCard, OpenRailOverlayServer, QuitOnClose};
use crate::ui::settings::{RestartTurnout, SettingsCategory};
use crate::ui::workspace::{ShowMapSources, ShowRailOverlay, TogglePanel};
use crate::{backend, lifecycle, updater, window};

actions!(
    turnout,
    [
        CheckForUpdates,
        OpenSettings,
        OpenWiki,
        ReportProblem,
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        CloseWindow,
    ]
);

const APP_MENU: &str = "Turnout";

/// Binds the keys, registers the app-level actions and installs the menus.
pub fn init(cx: &mut App) {
    cx.bind_keys(key_bindings());
    register_actions(cx);
    cx.set_menus(app_menus());
    let owned = app_menus().into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
}

/// `KeyBinding::new` takes explicit modifiers, so each OS spells its own.
#[cfg(target_os = "macos")]
fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-1", ShowRailOverlay, None),
        KeyBinding::new("cmd-2", ShowMapSources, None),
        KeyBinding::new("cmd-3", ShowGetStarted, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
    ]
}

#[cfg(not(target_os = "macos"))]
fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-1", ShowRailOverlay, None),
        KeyBinding::new("ctrl-2", ShowMapSources, None),
        KeyBinding::new("ctrl-3", ShowGetStarted, None),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-w", CloseWindow, None),
        KeyBinding::new("ctrl-m", Minimize, None),
    ]
}

fn register_actions(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| lifecycle::request_quit(cx));
    cx.on_action(|_: &QuitOnClose, cx| lifecycle::request_quit(cx));
    cx.on_action(|_: &OpenSettings, cx| window::settings::show(SettingsCategory::General, cx));
    cx.on_action(|_: &ShowAbout, cx| window::about::show(cx));
    cx.on_action(|_: &OpenWiki, cx| cx.open_url(WIKI_URL));
    cx.on_action(|_: &ShowStartWithNimby, cx| {
        window::settings::show(SettingsCategory::StartWithNimby, cx);
    });
    cx.on_action(|_: &ReportProblem, cx| report_problem(cx));
    // The General page's Updates group shows the check's progress and result.
    cx.on_action(|_: &CheckForUpdates, cx| {
        window::settings::show(SettingsCategory::General, cx);
        cx.defer(|cx| cx.dispatch_action(&updater::CheckForUpdates));
    });
    cx.on_action(|_: &RestartTurnout, cx| restart(cx));
    cx.on_action(|_: &ChooseGraphicsCard, cx| {
        window::settings::show(SettingsCategory::GraphicsCard, cx);
    });
    cx.on_action(|_: &OpenRailOverlayServer, cx| {
        window::settings::show(SettingsCategory::MapData, cx);
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| with_active_window(cx, |window, _| window.minimize_window()));
    cx.on_action(|_: &CloseWindow, cx| {
        with_active_window(cx, |window, cx| {
            if window::main::open_handle(cx) == Some(window.window_handle()) {
                window::main::close(window, cx);
            } else {
                window.remove_window();
            }
        });
    });
}

/// Opens the problem report form, or Turnout's issue tracker when the tile
/// servers aren't running (the form is registered with them).
fn report_problem(cx: &mut App) {
    if backend::settings_backend(cx).is_some() {
        cx.defer(|cx| cx.dispatch_action(&help::ReportProblem));
    } else {
        cx.open_url(ISSUES_URL);
    }
}

/// Restarts Turnout so a setting read at startup (the graphics card) takes
/// effect. The servers stop first, so the new process can take their ports.
fn restart(cx: &mut App) {
    backend::stop(cx);
    cx.restart();
}

fn with_active_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    let Some(handle) = cx.active_window() else {
        return;
    };
    // A key equivalent can still deliver input to its native window after
    // GPUI drains deferred actions. Keep the handle alive through dispatch.
    cx.spawn(async move |cx| {
        if handle.update(cx, |_, window, cx| f(window, cx)).is_err() {
            tracing::debug!("the active window closed before its menu action ran");
        }
    })
    .detach();
}

/// The menu tree. The macOS-only items (Services, Hide) are left out elsewhere.
pub fn app_menus() -> Vec<Menu> {
    let mut menus = vec![
        Menu::new(APP_MENU).items(app_menu_items()),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Rail Overlay", ShowRailOverlay),
            MenuItem::action("Map Sources", ShowMapSources),
            MenuItem::action("Get Started", ShowGetStarted),
            MenuItem::separator(),
            MenuItem::action("Hide or Show the Panel", TogglePanel),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ];
    // The in-window menu sits next to the full Help popover.
    if cfg!(target_os = "macos") {
        menus.push(Menu::new("Help").items([
            MenuItem::action("Get Started", ShowGetStarted),
            MenuItem::action("How to Add Turnout to NIMBY Rails", ShowAddInNimby),
            MenuItem::action("Turnout Wiki", OpenWiki),
            MenuItem::separator(),
            MenuItem::action("Report a Problem...", ReportProblem),
        ]));
    }
    menus
}

fn app_menu_items() -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::action("About Turnout", ShowAbout),
        MenuItem::action(
            if cfg!(target_os = "macos") {
                "Check for Updates..."
            } else {
                "Check for updates…"
            },
            CheckForUpdates,
        ),
        MenuItem::separator(),
        MenuItem::action("Settings...", OpenSettings),
        MenuItem::separator(),
    ];
    if cfg!(target_os = "macos") {
        items.extend([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Turnout", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
        ]);
    }
    items.push(MenuItem::action("Quit Turnout", Quit));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, .. } => Some(name.to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn only_the_native_menu_bar_duplicates_the_help_button() {
        assert_eq!(
            app_menus().iter().any(|menu| menu.name == "Help"),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn the_app_menu_ends_with_quit_and_reaches_settings() {
        let items = app_menu_items();
        let names = names(&items);
        assert_eq!(names.last().map(String::as_str), Some("Quit Turnout"));
        assert!(names.iter().any(|name| name == "Settings..."));
        assert_eq!(
            names.iter().any(|name| name == "Hide Turnout"),
            cfg!(target_os = "macos")
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod shortcuts {
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, TestAppContext};
    use turnout_app::ui::{notices, rail, workspace};

    use super::*;

    #[gpui_kit::test]
    fn close_shortcut_finishes_dispatch_before_removing_settings(cx: &mut TestAppContext) {
        crate::testing::init_app(cx);
        cx.update(|cx| window::settings::show(SettingsCategory::General, cx));
        cx.run_until_parked();
        let settings = cx.windows()[0];
        cx.update_window(settings, |_, window, cx| {
            window.activate_window();
            window.render_frame(cx);
            window.press("secondary-w", cx);
        })
        .expect("settings is open");
        assert_eq!(cx.windows(), [settings]);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 0);
    }

    fn keep_running(cx: &mut TestAppContext) {
        if cfg!(target_os = "linux") {
            cx.update_window(cx.windows()[0], |_, window, cx| {
                window.render_frame(cx);
                window.within("dialog").click("cancel", cx);
            })
            .expect("quit confirmation");
        } else {
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer(notices::QUIT_ANSWERS[1]);
        }
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn main_window_shortcuts_reuse_the_window_and_confirm_quit(cx: &mut TestAppContext) {
        let backend = crate::testing::init_app(cx);
        let rail = rail::seam::fake::FakeRailBackend::new();
        rail.group_tile.set(Some(std::time::SystemTime::now()));
        cx.update(|cx| {
            rail::init(rail, cx);
            let notices = notices::seam::fake::FakeNotices::new();
            notices.quit_on_close.set(true);
            notices::init(notices, cx);
            window::main::show(cx);
        });
        cx.run_until_parked();
        let main = cx.windows()[0];
        let press = |cx: &mut TestAppContext, key| {
            cx.update_window(main, |_, window, cx| {
                window.activate_window();
                window.render_frame(cx);
                window.press(key, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
        };
        press(cx, "secondary-2");
        assert_eq!(
            cx.update(|cx| workspace::page(cx)),
            workspace::Page::MapSources
        );
        assert_eq!(cx.windows(), vec![main]);
        press(cx, "secondary-q");
        keep_running(cx);
        press(cx, "secondary-w");
        keep_running(cx);
        assert_eq!(cx.windows(), vec![main]);
        assert_eq!(backend.stops(), 0);
    }

    #[gpui_kit::test]
    fn tray_quit_confirms_group_activity_after_the_window_closed(cx: &mut TestAppContext) {
        let backend = crate::testing::init_app(cx);
        let rail = rail::seam::fake::FakeRailBackend::new();
        rail.group_tile.set(Some(std::time::SystemTime::now()));
        cx.update(|cx| {
            rail::init(rail, cx);
            lifecycle::request_quit(cx);
        });
        cx.run_until_parked();
        keep_running(cx);
        assert_eq!(backend.stops(), 0);
    }
}
