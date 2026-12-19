//! The seam between the shell and the tile servers.
//!
//! Everything the shell needs from `turnout-backend` goes through this module:
//! - [`prepare_process`] is the single-threaded setup `main` runs first:
//!   logging and the `MLN_*` variables read from the stored settings.
//! - [`init_crash_reporting`] starts Sentry and the minidump reporter with
//!   [`crate::SENTRY_RELEASE`].
//! - [`start`] restores the overlays and starts ORM, the Apple token refresh
//!   and `CartoMetro`, before GPUI runs.
//! - [`install`] hands the running servers to the views: every view seam is
//!   implemented on the `turnout_backend::Backend` facade ([`Facade`]).
//! - [`Backend`] is what the shell itself asks of the servers.
//!
//! When the facade can't start (no data folder, no runtime), the shell runs
//! with [`ShellOnly`], which serves nothing, and the views show their headers.

mod events;
mod logging;
mod map;
mod onboarding;
mod rail;
mod report;
mod settings;
mod sources;
mod updates;
mod writes;

use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, Global};
use turnout_app::map::MapServices;
use turnout_app::ui::settings::SettingsBackend;
use turnout_backend::{BackendConfig, BackendEvents};

pub use map::Preview;

/// The localhost port of the single-instance handshake (`instance.rs`). It sits
/// below the group range, which starts at 17854 (`17853 + id`).
pub const INSTANCE_PORT: u16 = 17850;

/// The ORM server's fixed port. Tauri builds of Turnout hold it too, which is
/// how a still-running old version is recognised.
pub const ORM_PORT: u16 = 17854;

/// `mbgl`'s shared background pool size, read by the renderer at its start.
const MLN_BACKGROUND_THREADS: &str = "MLN_BACKGROUND_THREADS";
/// The GPU the Vulkan renderer picks, by adapter name.
const MLN_VULKAN_DEVICE_NAME: &str = "MLN_VULKAN_DEVICE_NAME";
/// Bounds of the background pool: half the logical cores within this range.
const BACKGROUND_THREADS_MIN: usize = 4;
const BACKGROUND_THREADS_MAX: usize = 8;
/// Assumed core count when the OS doesn't report one.
const FALLBACK_CORES: usize = 8;

/// What the running app asks of the tile servers.
pub trait Backend {
    /// A one-line summary for the tray tooltip and the status bar.
    fn status_line(&self) -> String;

    /// Stops every server within a bounded time. Called once more by the quit
    /// handler, so it must be idempotent.
    fn stop(&self);
}

/// Keeps the crash reporter running. Dropping it flushes Sentry.
pub type CrashReporting = sentry::ClientInitGuard;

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

/// The running `turnout_backend::Backend`, shared by every view seam. The
/// seams are implemented on it in this module's submodules.
#[derive(Clone)]
pub struct Facade {
    backend: Arc<turnout_backend::Backend>,
    writes: writes::Writes,
    running_gpu: Option<String>,
}

impl Deref for Facade {
    type Target = turnout_backend::Backend;

    fn deref(&self) -> &Self::Target {
        &self.backend
    }
}

/// The servers as [`start`] left them.
pub struct Started {
    facade: Option<(Facade, BackendEvents)>,
}

/// The facade and the map's services, for the shell's own wiring (map,
/// settings window).
struct Services {
    facade: Facade,
    map: Option<MapServices>,
}

impl Global for Services {}

/// Keep glibc's large, short-lived tile buffers out of per-thread arenas.
/// Otherwise the adaptive mmap threshold grows after a large image decode
/// and every worker can retain a burst's worth of free pages.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn configure_allocator() {
    use std::ffi::c_int;

    const M_ARENA_MAX: c_int = -8;
    const M_MMAP_THRESHOLD: c_int = -3;
    const ARENAS: c_int = 4;
    const MMAP_BYTES: c_int = 128 * 1024;
    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
    }
    // SAFETY: glibc's malloc.h options take integers. Startup is single-threaded.
    unsafe {
        mallopt(M_ARENA_MAX, ARENAS);
        mallopt(M_MMAP_THRESHOLD, MMAP_BYTES);
    }
}

/// Single-threaded process setup that has to run before any thread starts:
/// allocator limits, logging, then the renderer's environment.
pub fn prepare_process() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    configure_allocator();
    turnout_backend::telemetry::uptime();
    logging::init();
    set_renderer_environment();
}

/// Sizes `mbgl`'s background pool (vector tile layout for every ORM render
/// worker) to the machine, and pins the renderer to the GPU chosen in Settings
/// (a no-op on Metal). An explicit `MLN_BACKGROUND_THREADS` wins.
fn set_renderer_environment() {
    if std::env::var_os(MLN_BACKGROUND_THREADS).is_none() {
        let cores = std::thread::available_parallelism().map_or(FALLBACK_CORES, usize::from);
        let threads = (cores / 2).clamp(BACKGROUND_THREADS_MIN, BACKGROUND_THREADS_MAX);
        // SAFETY: `main` calls this first, before any thread exists (Sentry's
        // transport starts later, in `init_crash_reporting`), so nothing can
        // read the environment concurrently.
        unsafe { std::env::set_var(MLN_BACKGROUND_THREADS, threads.to_string()) };
    }
    if let Some(name) = turnout_settings::stored_gpu_adapter() {
        // SAFETY: as above, still single-threaded.
        unsafe { std::env::set_var(MLN_VULKAN_DEVICE_NAME, name) };
    }
}

/// Starts crash reporting, or returns `None` when the user turned it off or
/// the build has no DSN. The minidump reporter re-executes this binary, so
/// everything before this call runs in both processes.
pub fn init_crash_reporting(release: &'static str) -> Option<CrashReporting> {
    let guard = turnout_backend::crash_reporting::init(
        turnout_settings::read_raw_default,
        |mut options| {
            options.release = Some(release.into());
            options
        },
    )?;
    turnout_backend::telemetry::start_app_trace();
    turnout_backend::telemetry::spawn_reporter();
    Some(guard)
}

/// Starts the tile servers in the app data folder's settings.
pub fn start() -> Started {
    let Some(config) = BackendConfig::from_default_path() else {
        tracing::error!("no app data folder, so Turnout runs without its tile servers");
        return Started { facade: None };
    };
    let writes = match writes::Writes::start() {
        Ok(writes) => writes,
        Err(error) => {
            tracing::error!("couldn't start the settings worker: {error}");
            return Started { facade: None };
        }
    };
    match turnout_backend::Backend::start(&config) {
        Ok((backend, events)) => Started {
            facade: Some((
                Facade {
                    backend: Arc::new(backend),
                    writes,
                    running_gpu: std::env::var(MLN_VULKAN_DEVICE_NAME).ok(),
                },
                events,
            )),
        },
        Err(error) => {
            tracing::error!("the tile servers couldn't start: {error}");
            Started { facade: None }
        }
    }
}

/// Makes the servers reachable as [`AppBackend`] and hands them to the views:
/// the rail overlay, the map sources, the problem report, the map preview, the
/// settings pages and the updater. Then drains the backend's events.
pub fn install(started: Started, cx: &mut App) {
    let Some((facade, events)) = started.facade else {
        install_backend(Rc::new(ShellOnly), cx);
        return;
    };
    install_backend(Rc::new(facade.clone()), cx);
    turnout_app::ui::rail::init(Rc::new(facade.clone()), cx);
    turnout_app::ui::sources::install(Rc::new(facade.clone()), cx);
    turnout_app::ui::help::init(Rc::new(facade.clone()), cx);
    turnout_app::ui::notices::init(Rc::new(facade.clone()), cx);
    let preview = cx.new(|cx| Preview::read(&facade, cx));
    cx.set_global(map::PreviewModel(preview));
    updates::start(&facade, cx);
    let map = map::services(&facade);
    cx.set_global(Services { facade, map });
    events::start(events, cx);
}

/// Installs Get started over the servers. Call after [`install`] and after the
/// tray started, since step 4 speaks to whether `tray_shown`.
pub fn install_get_started(tray_shown: bool, cx: &mut App) {
    let Some(services) = cx.try_global::<Services>() else {
        return;
    };
    let get_started = onboarding::GetStarted {
        facade: services.facade.clone(),
        tray_shown,
    };
    turnout_app::ui::get_started::init(Rc::new(get_started), crate::window::main::show, cx);
}

/// Makes `backend` reachable as [`AppBackend`].
pub fn install_backend(backend: Rc<dyn Backend>, cx: &mut App) {
    cx.set_global(AppBackend(backend));
}

/// The settings pages' backend, once the servers run.
pub fn settings_backend(cx: &App) -> Option<Rc<dyn SettingsBackend>> {
    let services = cx.try_global::<Services>()?;
    Some(Rc::new(services.facade.clone()))
}

/// What the map needs, once the servers run.
pub fn map_services(cx: &App) -> Option<MapServices> {
    cx.try_global::<Services>()
        .and_then(|services| services.map.clone())
}

/// What the map shows from the servers, once they run.
pub fn preview(cx: &App) -> Option<gpui_kit::Entity<Preview>> {
    cx.try_global::<map::PreviewModel>()
        .map(|model| model.0.clone())
}

/// Re-reads what the map shows from the servers.
pub fn refresh_preview(cx: &mut App) {
    let (Some(preview), Some(services)) = (preview(cx), cx.try_global::<Services>()) else {
        return;
    };
    let facade = services.facade.clone();
    preview.update(cx, |preview, cx| preview.refresh(&facade, cx));
}

/// Tells the servers whether the main window, and so the map, has focus.
pub fn set_map_focused(focused: bool, cx: &App) {
    if let Some(services) = cx.try_global::<Services>() {
        services.facade.set_preview_focused(focused);
    }
}

/// The installed backend's status line.
pub fn status_line(cx: &App) -> String {
    cx.try_global::<AppBackend>().map_or_else(
        || SHELL_ONLY_STATUS.to_owned(),
        |backend| backend.0.status_line(),
    )
}

/// Stops the installed backend's servers.
pub fn stop(cx: &mut App) {
    turnout_app::ui::settings::flush_pending(cx);
    if let Some(backend) = cx.try_global::<AppBackend>() {
        backend.0.stop();
    }
}

impl Backend for Facade {
    fn status_line(&self) -> String {
        status_text(
            self.orm_health().disabled_reason.is_none(),
            self.overlay_status().groups.len(),
        )
    }

    fn stop(&self) {
        self.writes.flush();
        turnout_backend::Backend::stop(self);
    }
}

/// The status line for the rail overlay's state and the number of map sources.
fn status_text(orm_running: bool, sources: usize) -> String {
    let orm = if orm_running {
        "Rail overlay ready"
    } else {
        "Rail overlay unavailable"
    };
    match sources {
        0 => format!("{orm} · no map sources"),
        1 => format!("{orm} · serving 1 map source"),
        n => format!("{orm} · serving {n} map sources"),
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

#[cfg(test)]
mod tests {
    use super::status_text;

    #[test]
    fn the_status_line_counts_map_sources() {
        assert_eq!(status_text(true, 0), "Rail overlay ready · no map sources");
        assert_eq!(
            status_text(true, 1),
            "Rail overlay ready · serving 1 map source"
        );
        assert_eq!(
            status_text(false, 3),
            "Rail overlay unavailable · serving 3 map sources"
        );
    }
}
