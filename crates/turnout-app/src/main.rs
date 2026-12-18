//! Turnout's desktop app: the tile servers NIMBY Rails reads, a window to
//! manage them and a tray icon that keeps them running with the window closed.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod backend;
mod channel;
mod instance;
mod lifecycle;
mod menu;
mod theme;
mod tray;
mod window;
// P5b adds `mod map;` (the map widget) here.
// Built for its tests until the shell starts it with the backend's runtime
// and settings store (after P3b).
#[cfg(all(test, feature = "test-support"))]
mod updater;
#[cfg(all(test, feature = "test-support"))]
mod testing;

use std::rc::Rc;

use gpui_kit::{App, QuitMode};
use turnout_app::ui;

use crate::backend::{Backend, CrashReporting};
use crate::instance::{Claim, Listener};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const VERSION_FLAG: &str = "--version";
/// The Sentry release. It keeps the binary's Tauri-era name so the GPUI
/// releases sit next to v0.8.x in Sentry.
const SENTRY_RELEASE: &str = concat!("turnout-tauri@", env!("CARGO_PKG_VERSION"));
/// The Windows `AppUserModelID` and the name the OS shows.
const APP_ID: &str = "io.sorlie.turnout";
const APP_NAME: &str = "Turnout";

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == VERSION_FLAG)
    {
        println!("{VERSION}");
        return;
    }
    // Everything up to the crash reporter runs in the reporter process too.
    backend::prepare_process();
    let crash_reporting = backend::init_crash_reporting(SENTRY_RELEASE);
    log_bundle_kind();
    let listener = match instance::claim() {
        Claim::First(listener) => Some(listener),
        Claim::Forwarded => return,
        Claim::Legacy => {
            run_legacy_notice();
            return;
        }
        Claim::Unavailable(error) => {
            tracing::warn!("single-instance port unavailable, running anyway: {error}");
            None
        }
    };
    // The servers start before the UI, so NIMBY Rails never waits on it.
    let backend = backend::start();
    run(backend, listener, crash_reporting);
}

/// Logs how this copy was installed. Reading the bundle marker keeps the one
/// marker static (in `turnout_updater`) in the binary for the packagers.
fn log_bundle_kind() {
    match turnout_updater::detect_bundle_kind() {
        Ok(kind) => tracing::info!("Turnout {VERSION} ({kind:?})"),
        Err(error) => tracing::info!("Turnout {VERSION} (bundle: {error})"),
    }
}

fn run(
    backend: Rc<dyn Backend>,
    listener: Option<Listener>,
    crash_reporting: Option<CrashReporting>,
) {
    let app = gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(lifecycle::QUIT_MODE);
    app.on_reopen(window::main::show);
    app.run(move |cx| {
        cx.set_app_identity(APP_ID, APP_NAME);
        gpui_kit::init(cx);
        // P3b: `runtime::init_from_handle(cx, backend.handle())` goes here.
        theme::init(cx);
        backend::install(backend, cx);
        lifecycle::init(crash_reporting, cx);
        window::init(cx);
        // P3b and P5: model entities and `events::start(cx)` go here.
        #[cfg(feature = "driver")]
        ui::sources::init(cx);
        menu::init(cx);
        start_tray(cx);
        if let Some(listener) = listener {
            instance::serve(listener, cx);
        }
        window::main::show(cx);
        // P6b: `updater::start(cx)` goes here.
    });
}

fn start_tray(cx: &mut App) {
    if tray::start(cx) {
        tray::set_status(&backend::status_line(cx), cx);
    }
}

/// Shows only the notice about the old Turnout, then exits.
fn run_legacy_notice() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            cx.set_app_identity(APP_ID, APP_NAME);
            gpui_kit::init(cx);
            theme::init(cx);
            window::legacy::show(cx);
        });
}
