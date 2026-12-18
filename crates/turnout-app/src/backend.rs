//! The seam between the shell and the tile servers.
//!
//! Everything the shell needs from `turnout-backend` goes through this module,
//! so the GPUI side builds and is tested without it. The P3b `Backend` facade
//! is wired in here and nowhere else:
//! - [`prepare_process`] is the single-threaded setup `main` runs first:
//!   logging and the `MLN_*` variables read from the stored settings.
//! - [`init_crash_reporting`] starts Sentry and the minidump reporter with
//!   [`crate::SENTRY_RELEASE`].
//! - [`start`] restores the overlays and starts ORM, the Apple token refresh
//!   and `CartoMetro`, before GPUI runs.
//! - [`Backend`] is what the running app asks of the servers.
//!
//! Until then the shell runs with [`ShellOnly`], which serves nothing.

use std::rc::Rc;

use gpui_kit::{App, Global};

/// The localhost port of the single-instance handshake (`instance.rs`). It sits
/// below the group range, which starts at 17854 (`17853 + id`).
pub const INSTANCE_PORT: u16 = 17850;

/// The ORM server's fixed port. Tauri builds of Turnout hold it too, which is
/// how a still-running old version is recognised.
pub const ORM_PORT: u16 = 17854;

/// What the running app asks of the tile servers.
pub trait Backend {
    /// A one-line summary for the tray tooltip and the status bar.
    fn status_line(&self) -> String;

    /// Stops every server within a bounded time. Called once more by the quit
    /// handler, so it must be idempotent.
    fn stop(&self);
}

/// Keeps the crash reporter running. Dropping it flushes Sentry.
pub struct CrashReporting;

/// The servers of this process, reachable from any GPUI context.
pub struct AppBackend(pub Rc<dyn Backend>);

impl Global for AppBackend {}

/// The shell without servers.
pub struct ShellOnly;

const SHELL_ONLY_STATUS: &str = "Turnout is running";

impl Backend for ShellOnly {
    fn status_line(&self) -> String {
        SHELL_ONLY_STATUS.to_owned()
    }

    fn stop(&self) {}
}

/// Single-threaded process setup that has to run before any thread starts.
pub fn prepare_process() {}

/// Starts crash reporting, or returns `None` when the user turned it off.
/// The minidump reporter re-executes this binary, so everything before this
/// call runs in both processes.
pub fn init_crash_reporting(_release: &'static str) -> Option<CrashReporting> {
    None
}

/// Starts the tile servers.
pub fn start() -> Rc<dyn Backend> {
    Rc::new(ShellOnly)
}

/// Makes `backend` reachable as [`AppBackend`].
pub fn install(backend: Rc<dyn Backend>, cx: &mut App) {
    cx.set_global(AppBackend(backend));
}

/// The installed backend's status line.
pub fn status_line(cx: &App) -> String {
    cx.try_global::<AppBackend>().map_or_else(
        || SHELL_ONLY_STATUS.to_owned(),
        |backend| backend.0.status_line(),
    )
}

/// Stops the installed backend's servers.
pub fn stop(cx: &App) {
    if let Some(backend) = cx.try_global::<AppBackend>() {
        backend.0.stop();
    }
}

/// A backend for tests that records whether it was stopped.
#[cfg(all(test, feature = "test-support"))]
pub mod fake {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::Backend;

    #[derive(Default)]
    pub struct FakeBackend {
        stops: Cell<usize>,
    }

    impl FakeBackend {
        pub fn new() -> Rc<Self> {
            Rc::new(Self::default())
        }

        pub fn stops(&self) -> usize {
            self.stops.get()
        }
    }

    impl Backend for FakeBackend {
        fn status_line(&self) -> String {
            "Serving 2 map sources".to_owned()
        }

        fn stop(&self) {
            self.stops.set(self.stops.get() + 1);
        }
    }
}
