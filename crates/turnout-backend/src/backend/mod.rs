//! The backend facade: one [`Backend`] the app shell starts before its UI and
//! calls into, and one [`BackendEvents`] channel it listens on.
//!
//! [`Backend::start`] owns the tokio runtime and brings the servers up in the
//! order NIMBY Rails needs: saved overlay groups, then the ORM overlay, then
//! the Apple Maps token refresher, then `CartoMetro`. Every method is a plain
//! Rust call. The `async` ones return a `'static` future whose work runs on the
//! backend's runtime, so any executor can await it.

mod events;
mod link;
mod orm;
mod overlays;
mod start;

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use turnout_settings::{MapView, Onboarding, Settings, Store};

use crate::apple_token::AppleRefresh;
use crate::cartometro::CartoMetroState;
use crate::error::{CommandError, CommandResult};
use crate::gpu::{self, GpuInfo};
use crate::nimby_launch::{self, NimbyLaunchSetup};
use crate::orm_tiles::{OrmAvailability, OrmHandle};
use crate::overlay::OverlayState;
use crate::server_core::UnpoisonExt;
use crate::activity::{SourceActivity, SourceKey};
use crate::{log_tail, orm_tiles};

pub use events::{BackendEvent, BackendEvents, OrmHealth, Server, ServerProblem};
pub use link::LinkKind;
pub use overlays::{Direction, TemplateKind};

use events::EventSender;

/// How long a shutdown waits for the runtime's tasks to stop, so the servers'
/// ports are free when it returns.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Where the backend keeps its state.
#[derive(Clone, Debug)]
pub struct BackendConfig {
    /// The settings file (`settings.json`).
    pub settings_path: PathBuf,
}

impl BackendConfig {
    #[must_use]
    pub fn new(settings_path: impl Into<PathBuf>) -> Self {
        Self {
            settings_path: settings_path.into(),
        }
    }

    /// The settings file in the app data folder, or `None` when the OS reports
    /// no data folder.
    #[must_use]
    pub fn from_default_path() -> Option<Self> {
        turnout_settings::default_path().map(Self::new)
    }
}

/// The running backend. [`stop`](Backend::stop), or dropping it, stops every
/// server.
pub struct Backend {
    /// `None` once stopped.
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    handle: tokio::runtime::Handle,
    inner: Arc<Inner>,
}

/// What the methods share with the tasks they run on the runtime.
struct Inner {
    store: Arc<Store>,
    overlays: Arc<OverlayState>,
    orm: Option<OrmHandle>,
    orm_availability: OrmAvailability,
    apple: Arc<AppleRefresh>,
    cartometro: CartoMetroState,
    events: EventSender,
    problems: Mutex<Vec<ServerProblem>>,
}

impl Inner {
    /// Records a server that isn't serving its port, and tells the UI.
    fn report(&self, problem: ServerProblem) {
        self.problems.lock().unpoison().push(problem.clone());
        self.events.send(BackendEvent::ServerUnavailable(problem));
    }

    fn settings(&self) -> Settings {
        turnout_settings::load(&self.store)
    }
}

impl Backend {
    /// The settings file the backend reads and writes.
    #[must_use]
    pub fn settings_path(&self) -> &std::path::Path {
        self.inner.store.path()
    }

    /// The runtime's handle, for the UI's tokio-dependent work.
    #[must_use]
    pub fn handle(&self) -> tokio::runtime::Handle {
        self.handle.clone()
    }

    /// Runs `task` on the backend's runtime and returns a future of its result
    /// that needs no tokio context. A task that panics or is cancelled by
    /// shutdown ends in an error.
    fn spawn<T, F>(
        &self,
        task: impl FnOnce(Arc<Inner>) -> F,
    ) -> impl Future<Output = CommandResult<T>> + Send + 'static
    where
        F: Future<Output = CommandResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let join = self.handle.spawn(task(Arc::clone(&self.inner)));
        async move {
            join.await
                .map_err(|e| CommandError::Other(format!("the backend task ended early: {e}")))?
        }
    }

    // --- Settings ---

    /// Every setting, as stored now.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.inner.settings()
    }

    /// Saves the settings window's preferences and applies them: a new ORM
    /// base URL takes effect at once, and switching Apple auto-refresh wakes
    /// the refresher. A GPU change applies at the next launch. Sends
    /// [`BackendEvent::SettingsChanged`].
    pub fn set_settings(&self, settings: &Settings) -> CommandResult<()> {
        let inner = &self.inner;
        let changes = turnout_settings::apply_preferences(&inner.store, settings)?;
        if let Some(was) = changes.gpu_adapter_was {
            tracing::info!(
                from = was.as_deref().unwrap_or("auto"),
                to = settings.gpu_adapter.as_deref().unwrap_or("auto"),
                "GPU adapter changed",
            );
        }
        if let Some(orm) = &inner.orm {
            orm.set_base_url(orm_tiles::resolve_base(settings.orm_base_url.as_deref()));
        }
        inner
            .events
            .send(BackendEvent::SettingsChanged(Box::new(inner.settings())));
        if changes.apple_auto_refresh_toggled {
            inner.apple.wake();
        }
        Ok(())
    }

    /// Whether this install was used before the GPUI app: the Tauri app's
    /// tour was finished, map sources were saved, or ORM options were saved.
    #[must_use]
    pub fn used_before(&self) -> bool {
        let store = &self.inner.store;
        let saved_groups = store
            .get(turnout_settings::keys::OVERLAY_GROUPS)
            .and_then(|groups| groups.as_array().map(|groups| !groups.is_empty()))
            .unwrap_or(false);
        self.inner.settings().tutorial_completed
            || saved_groups
            || !turnout_settings::orm_options(store).is_empty()
    }

    /// Whether "Check for updates" is on. A missing key means on.
    #[must_use]
    pub fn check_for_updates(&self) -> bool {
        self.inner.settings().network.check_for_updates
    }

    /// Saves the "Check for updates" toggle, which the updater owns.
    pub fn set_check_for_updates(&self, on: bool) -> CommandResult<()> {
        Ok(turnout_settings::set_check_for_updates(
            &self.inner.store,
            on,
        )?)
    }

    /// Checks that `url` (empty for the default) serves `OpenRailwayMap` tiles.
    /// The error says, in a sentence for the settings window, why it doesn't.
    pub fn check_orm_base(
        &self,
        url: &str,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let base = orm_tiles::resolve_base(Some(url));
        let check = self.spawn(|_| async move { Ok(crate::orm_net::probe_base(&base).await) });
        async move { check.await.map_err(|e| e.to_string())? }
    }

    /// Saves the preview map's camera.
    pub fn set_map_view(&self, view: MapView) -> CommandResult<()> {
        Ok(turnout_settings::set_map_view(&self.inner.store, view)?)
    }

    /// Saves the Get started guide's progress.
    pub fn set_onboarding(&self, onboarding: &Onboarding) -> CommandResult<()> {
        Ok(turnout_settings::set_onboarding(
            &self.inner.store,
            onboarding,
        )?)
    }

    /// Records that the "still running in the tray" notice was shown.
    pub fn set_tray_notice_shown(&self) -> CommandResult<()> {
        Ok(turnout_settings::set_tray_notice_shown(&self.inner.store)?)
    }

    /// Records that the existing-user banner was dismissed.
    pub fn set_existing_user_banner_dismissed(&self) -> CommandResult<()> {
        Ok(turnout_settings::set_existing_user_banner_dismissed(
            &self.inner.store,
        )?)
    }

    // --- Machine and NIMBY Rails ---

    /// The GPUs ORM rendering can use, best hardware first.
    #[must_use]
    pub fn list_gpu_adapters(&self) -> Vec<GpuInfo> {
        gpu::list_gpus()
    }

    /// The recent log lines, for a problem report.
    #[must_use]
    pub fn recent_log(&self) -> String {
        log_tail::contents()
    }

    /// The Steam launch options that start Turnout with NIMBY Rails.
    #[must_use]
    pub fn launch_setup(&self) -> NimbyLaunchSetup {
        nimby_launch::nimby_launch_setup()
    }

    /// What NIMBY Rails fetched recently, per source: each ORM link it used and
    /// each group server it read. Preview requests don't count.
    #[must_use]
    pub fn nimby_activity(&self) -> Vec<crate::activity::SourceActivity> {
        let links = self
            .inner
            .orm
            .as_ref()
            .map_or_else(Vec::new, OrmHandle::nimby_activity);
        let orm = links.into_iter().map(|link| SourceActivity {
            source: SourceKey::Orm {
                query: link.query,
                view: link.view,
            },
            last_tilejson: link.tilejson_at,
            last_tile: link.tile_at,
            last_outcome: link.last_outcome,
            failed_tiles: link.failed_tiles,
        });
        let groups = crate::overlay::nimby_activity(&self.inner.overlays)
            .into_iter()
            .filter(|(_, seen)| seen.tile.is_some())
            .map(|(id, seen)| SourceActivity {
                source: SourceKey::Group { id },
                last_tilejson: seen.tilejson,
                last_tile: seen.tile,
                last_outcome: None,
                failed_tiles: 0,
            });
        orm.chain(groups).collect()
    }

    /// Servers that aren't serving their fixed port.
    #[must_use]
    pub fn server_problems(&self) -> Vec<ServerProblem> {
        self.inner.problems.lock().unpoison().clone()
    }

    /// The kind of map service `url` points at, asking the server when its
    /// text doesn't show it.
    pub fn probe_map_link(
        &self,
        url: String,
    ) -> impl Future<Output = CommandResult<LinkKind>> + Send + 'static {
        self.spawn(|_| async move { Ok(link::probe(&url).await) })
    }

    /// Stops every server and the runtime, waiting briefly so their ports are
    /// free when it returns. Dropping the backend does the same.
    pub fn shutdown(self) {
        drop(self);
    }

    /// Stops every server, the ORM render workers and the runtime, waiting a
    /// bounded time for each. Later calls do nothing, and the methods that need
    /// the runtime fail from then on.
    pub fn stop(&self) {
        let Some(runtime) = self.runtime.lock().unpoison().take() else {
            return;
        };
        crate::cartometro::stop_cartometro(&self.inner.cartometro);
        if let Some(orm) = &self.inner.orm {
            orm.stop();
        }
        // Waiting for the workers would block an async caller's thread.
        if tokio::runtime::Handle::try_current().is_ok() {
            runtime.shutdown_background();
        } else {
            runtime.shutdown_timeout(SHUTDOWN_TIMEOUT);
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop();
    }
}
