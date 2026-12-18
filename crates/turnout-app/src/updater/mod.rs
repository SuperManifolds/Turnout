//! Self-update. While "Check for updates" is on, the app checks the release manifest shortly
//! after startup and then every hour. A newer version raises the consent prompt ("Version X
//! is available. Download and install?"). Only after the user accepts does it download,
//! verify and install the update through `turnout_updater`, then restart into the new
//! version, or quit so the Windows installer can replace the app and relaunch it.
//!
//! Seams to the rest of the app:
//! - network and install work runs on the backend's tokio runtime, passed in as a
//!   [`tokio::runtime::Handle`];
//! - the toggle reads and writes [`SettingsStore`] at [`CHECK_FOR_UPDATES_KEY`];
//! - the app shell places [`UpdateChip`], [`UpdatePrompt`] and [`UpdateSettings`] (made by
//!   [`chip`], [`prompt`] and [`settings_section`]) and dispatches [`CheckForUpdates`] from
//!   its menu once [`init`] has registered the actions.

#[cfg(feature = "test-support")]
mod bridge;
mod settings;
mod tokio_task;
mod view;

#[cfg(test)]
mod tests;

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{App, Context, Entity, EventEmitter, Global, Subscription, Task, actions};
use semver::Version;
use tokio::runtime::Handle;
use turnout_updater::{
    Error, InstallContext, InstallOutcome, Progress, Update, Updater, UpdaterConfig,
    VerifiedPackage, remove_stale_downloads,
};

pub use settings::{CHECK_FOR_UPDATES_KEY, SettingsStore};
pub use view::{UpdateChip, UpdatePrompt, UpdateSettings, chip, prompt, settings_section};

use tokio_task::{TokioTask, join_error};

/// The running app's version, the one the manifest is compared with.
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Delay before the first automatic check, so a slow network never holds up the tile
/// servers starting.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
/// Time between automatic checks.
const CHECK_INTERVAL: Duration = Duration::from_hours(1);
/// How often download progress reaches the UI.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Stand-in for "no total yet" in [`DownloadProgress`].
const UNKNOWN_TOTAL: u64 = 0;

actions!(
    updater,
    [
        /// Checks for an update now and reports the result.
        CheckForUpdates,
        /// Downloads and installs the offered update, then restarts.
        InstallUpdate,
        /// Restarts into an installed update.
        RestartToUpdate,
        /// Hides the offered update or the last error.
        DismissUpdate,
    ]
);

/// When automatic checks run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// From turning checks on (at startup, or with the toggle) to the first check.
    pub first_check: Duration,
    /// Between later checks.
    pub interval: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            first_check: FIRST_CHECK_DELAY,
            interval: CHECK_INTERVAL,
        }
    }
}

/// Who asked for a check. Automatic checks stay quiet when nothing is found or the check
/// fails; manual ones report both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckType {
    Automatic,
    Manual,
}

/// The step that failed in [`UpdateStatus::Errored`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedStep {
    /// A check the user asked for.
    Check,
    /// Downloading, verifying or installing an update the user accepted.
    Install,
}

/// Where the updater is. Only checks the user asked for and installs the user accepted
/// end in [`UpdateStatus::Errored`]; a failed automatic check goes back to `Idle`.
#[derive(Clone, Debug)]
pub enum UpdateStatus {
    Idle,
    Checking,
    /// A newer version was found and the consent prompt is up.
    Available {
        update: Arc<Update>,
    },
    /// The user accepted; `progress` runs from 0 to 1 once the size is known.
    Downloading {
        version: Version,
        progress: Option<f32>,
    },
    Installing {
        version: Version,
    },
    /// Installed; the app is restarting into it.
    ReadyToRestart {
        version: Version,
    },
    /// The Windows installer runs and the app is quitting so it can replace it.
    InstallerLaunched {
        version: Version,
    },
    Errored {
        error: Arc<Error>,
        step: FailedStep,
    },
}

/// What the updater tells views beyond its status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateEvent {
    /// A manual check found nothing newer.
    UpToDate,
    /// A newer version is offered.
    Available(Version),
    /// An accepted update failed to download, verify or install.
    InstallFailed,
}

/// Bytes downloaded so far, written by the download on the tokio runtime and read by the
/// UI every [`PROGRESS_INTERVAL`].
#[derive(Default)]
struct DownloadProgress {
    downloaded: AtomicU64,
    total: AtomicU64,
}

impl DownloadProgress {
    fn record(&self, progress: Progress) {
        self.downloaded
            .store(progress.downloaded, Ordering::Relaxed);
        self.total
            .store(progress.total.unwrap_or(UNKNOWN_TOTAL), Ordering::Relaxed);
    }

    fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        if total == UNKNOWN_TOTAL {
            return None;
        }
        let downloaded = self.downloaded.load(Ordering::Relaxed);
        Some((downloaded as f64 / total as f64).min(1.0) as f32)
    }
}

/// The app's updater: the state machine, the hourly checks, and the install.
pub struct AutoUpdater {
    status: UpdateStatus,
    /// The updater, or why this install can't check for updates at all.
    updater: Result<Arc<Updater>, Arc<Error>>,
    runtime: Handle,
    settings: Rc<dyn SettingsStore>,
    schedule: Schedule,
    enabled: bool,
    check_type: CheckType,
    /// The check, download or install in flight. Dropping it cancels the network work.
    pending: Option<Task<()>>,
    progress_task: Option<Task<()>>,
    /// The automatic checks, while the setting is on.
    poll_task: Option<Task<()>>,
    /// A version the user chose "Later" for: automatic checks don't offer it again this run.
    dismissed_version: Option<Version>,
    /// Installs every offered update without the prompt, for the release pipeline's
    /// forward-bridge test.
    #[cfg(feature = "test-support")]
    accept_offers: bool,
    _wake: Subscription,
}

impl EventEmitter<UpdateEvent> for AutoUpdater {}

impl AutoUpdater {
    /// The production updater: Turnout's endpoint and release key, this binary's bundle
    /// kind, downloads under the system temp dir. Also removes downloads that earlier runs
    /// left behind.
    pub fn production(
        runtime: Handle,
        settings: Rc<dyn SettingsStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = UpdaterConfig::turnout(APP_VERSION);
        #[cfg(feature = "test-support")]
        let config = config.and_then(UpdaterConfig::with_env_overrides);
        let updater = config.and_then(|config| {
            let download_root = config.download_root.clone();
            let updater = Updater::new(config, InstallContext::detect()?)?;
            runtime.spawn_blocking(move || remove_stale_downloads(&download_root));
            Ok(updater)
        });
        if let Err(error) = &updater {
            tracing::warn!("updates are unavailable: {error}");
        }
        Self::new(updater, runtime, settings, Schedule::default(), cx).with_bridge_overrides()
    }

    /// In `test-support` builds, accepts offers without the prompt when the forward-bridge
    /// test asks for it.
    #[cfg(feature = "test-support")]
    fn with_bridge_overrides(self) -> Self {
        Self {
            accept_offers: bridge::accepts_offers(),
            ..self
        }
    }

    #[cfg(not(feature = "test-support"))]
    fn with_bridge_overrides(self) -> Self {
        self
    }

    /// An updater over `updater`, checking on `schedule` while the setting is on.
    pub fn new(
        updater: turnout_updater::Result<Updater>,
        runtime: Handle,
        settings: Rc<dyn SettingsStore>,
        schedule: Schedule,
        cx: &mut Context<Self>,
    ) -> Self {
        let enabled = settings::check_for_updates(settings.as_ref());
        let weak = cx.weak_entity();
        let wake = cx.on_system_wake(move |cx| {
            let _ = weak.update(cx, AutoUpdater::handle_wake);
        });
        let mut this = Self {
            status: UpdateStatus::Idle,
            updater: updater.map(Arc::new).map_err(Arc::new),
            runtime,
            settings,
            schedule,
            enabled,
            check_type: CheckType::Automatic,
            pending: None,
            progress_task: None,
            poll_task: None,
            dismissed_version: None,
            #[cfg(feature = "test-support")]
            accept_offers: false,
            _wake: wake,
        };
        if enabled {
            this.start_polling(cx);
        }
        this
    }

    #[must_use]
    pub fn status(&self) -> &UpdateStatus {
        &self.status
    }

    /// Whether "Check for updates" is on.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The running version, as the manifest is compared with it.
    #[must_use]
    pub fn current_version(&self) -> String {
        self.updater.as_ref().map_or_else(
            |_| APP_VERSION.to_owned(),
            |updater| updater.current_version().to_string(),
        )
    }

    /// Turns "Check for updates" on or off, saves it, and starts or stops the checks.
    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Err(error) = self.settings.set_bool(CHECK_FOR_UPDATES_KEY, enabled) {
            tracing::warn!("saving {CHECK_FOR_UPDATES_KEY} failed: {error}");
        }
        self.enabled = enabled;
        if !enabled {
            self.poll_task = None;
            if self.check_type == CheckType::Automatic
                && matches!(self.status, UpdateStatus::Checking)
            {
                self.pending = None;
                self.status = UpdateStatus::Idle;
            }
        } else if self.poll_task.is_none() {
            self.start_polling(cx);
        }
        cx.notify();
    }

    /// Checks now. A check already in flight is kept, and becomes manual when this one is.
    pub fn poll(&mut self, check_type: CheckType, cx: &mut Context<Self>) {
        if matches!(self.status, UpdateStatus::Checking) {
            if check_type == CheckType::Manual {
                self.check_type = CheckType::Manual;
            }
            return;
        }
        let busy = match self.status {
            UpdateStatus::Downloading { .. }
            | UpdateStatus::Installing { .. }
            | UpdateStatus::ReadyToRestart { .. }
            | UpdateStatus::InstallerLaunched { .. } => true,
            UpdateStatus::Available { .. } => check_type == CheckType::Automatic,
            UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::Errored { .. } => false,
        };
        if !busy {
            self.start_check(check_type, cx);
        }
    }

    /// The user accepted the offered update: download, verify and install it, then restart.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        if let UpdateStatus::Available { update } = &self.status {
            self.start_install(update.version.clone(), cx);
        }
    }

    /// Restarts into an installed update.
    pub fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.status, UpdateStatus::ReadyToRestart { .. }) {
            cx.defer(App::restart);
        }
    }

    /// "Later" on the prompt, or closing an error.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        match &self.status {
            UpdateStatus::Available { update } => {
                self.dismissed_version = Some(update.version.clone());
            }
            UpdateStatus::Errored { .. } => {}
            _ => return,
        }
        self.set_status(UpdateStatus::Idle, cx);
    }

    /// After sleep, a check or download in flight is likely stuck on a dead connection:
    /// start it again. An install is never interrupted.
    pub fn handle_wake(&mut self, cx: &mut Context<Self>) {
        match self.status {
            UpdateStatus::Checking => {
                self.pending = None;
                self.start_check(self.check_type, cx);
            }
            UpdateStatus::Downloading { ref version, .. } => {
                self.start_install(version.clone(), cx);
            }
            _ => {}
        }
    }

    fn set_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let Schedule {
            first_check,
            interval,
        } = self.schedule;
        self.poll_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(first_check).await;
            while this
                .update(cx, |this, cx| this.poll(CheckType::Automatic, cx))
                .is_ok()
            {
                cx.background_executor().timer(interval).await;
            }
        }));
    }

    fn start_check(&mut self, check_type: CheckType, cx: &mut Context<Self>) {
        self.check_type = check_type;
        let updater = match &self.updater {
            Ok(updater) => Arc::clone(updater),
            Err(error) => {
                let error = Arc::clone(error);
                self.finish_check(Err(error), cx);
                return;
            }
        };
        self.set_status(UpdateStatus::Checking, cx);
        let job = TokioTask::spawn(&self.runtime, async move { updater.check().await });
        self.pending = Some(cx.spawn(async move |this, cx| {
            let result = job.await.map_err(join_error).and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.finish_check(result.map_err(Arc::new), cx);
            });
        }));
    }

    fn finish_check(&mut self, result: Result<Option<Update>, Arc<Error>>, cx: &mut Context<Self>) {
        self.pending = None;
        let manual = self.check_type == CheckType::Manual;
        match result {
            Ok(None) => {
                self.set_status(UpdateStatus::Idle, cx);
                if manual {
                    cx.emit(UpdateEvent::UpToDate);
                }
            }
            Ok(Some(update)) => {
                if !manual && self.dismissed_version.as_ref() == Some(&update.version) {
                    self.set_status(UpdateStatus::Idle, cx);
                    return;
                }
                let version = update.version.clone();
                self.set_status(
                    UpdateStatus::Available {
                        update: Arc::new(update),
                    },
                    cx,
                );
                cx.emit(UpdateEvent::Available(version));
                #[cfg(feature = "test-support")]
                if self.accept_offers {
                    tracing::info!(
                        "accepting the update without the prompt ({})",
                        bridge::ACCEPT_ENV
                    );
                    self.install(cx);
                }
            }
            Err(error) if manual => {
                tracing::warn!("checking for updates failed: {error}");
                self.set_status(
                    UpdateStatus::Errored {
                        error,
                        step: FailedStep::Check,
                    },
                    cx,
                );
            }
            Err(error) => {
                tracing::info!("automatic update check failed: {error}");
                self.set_status(UpdateStatus::Idle, cx);
            }
        }
    }

    fn start_install(&mut self, version: Version, cx: &mut Context<Self>) {
        let Ok(updater) = self.updater.clone() else {
            return;
        };
        tracing::info!(%version, "installing update");
        self.set_status(
            UpdateStatus::Downloading {
                version,
                progress: None,
            },
            cx,
        );
        let progress = Arc::new(DownloadProgress::default());
        let job = TokioTask::spawn(
            &self.runtime,
            download(Arc::clone(&updater), Arc::clone(&progress)),
        );
        self.progress_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_INTERVAL).await;
                let fraction = progress.fraction();
                if this
                    .update(cx, |this, cx| this.show_progress(fraction, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.pending = Some(cx.spawn(async move |this, cx| {
            let result = job.await.map_err(join_error).and_then(|result| result);
            let _ = this.update(cx, |this, cx| this.finish_download(updater, result, cx));
        }));
    }

    fn show_progress(&mut self, fraction: Option<f32>, cx: &mut Context<Self>) {
        if let UpdateStatus::Downloading { progress, .. } = &mut self.status
            && *progress != fraction
        {
            *progress = fraction;
            cx.notify();
        }
    }

    fn finish_download(
        &mut self,
        updater: Arc<Updater>,
        result: turnout_updater::Result<Option<VerifiedPackage>>,
        cx: &mut Context<Self>,
    ) {
        self.pending = None;
        self.progress_task = None;
        let package = match result {
            Ok(Some(package)) => package,
            Ok(None) => {
                self.set_status(UpdateStatus::Idle, cx);
                return;
            }
            Err(error) => {
                self.fail_install(error, cx);
                return;
            }
        };
        let version = package.version().clone();
        self.set_status(
            UpdateStatus::Installing {
                version: version.clone(),
            },
            cx,
        );
        let job = TokioTask::spawn_blocking(&self.runtime, move || updater.install(package));
        self.pending = Some(cx.spawn(async move |this, cx| {
            let result = job.await.map_err(join_error).and_then(|result| result);
            let _ = this.update(cx, |this, cx| this.finish_install(version, result, cx));
        }));
    }

    fn finish_install(
        &mut self,
        version: Version,
        result: turnout_updater::Result<InstallOutcome>,
        cx: &mut Context<Self>,
    ) {
        self.pending = None;
        match result {
            Err(error) => self.fail_install(error, cx),
            Ok(InstallOutcome::RestartRequired { relaunch }) => {
                tracing::info!(%version, "update installed, restarting");
                if let Some(path) = relaunch {
                    cx.set_restart_path(path);
                }
                self.set_status(UpdateStatus::ReadyToRestart { version }, cx);
                cx.defer(App::restart);
            }
            Ok(InstallOutcome::InstallerLaunched) => {
                tracing::info!(%version, "installer started, quitting");
                self.set_status(UpdateStatus::InstallerLaunched { version }, cx);
                cx.defer(|cx| cx.quit());
            }
        }
    }

    fn fail_install(&mut self, error: Error, cx: &mut Context<Self>) {
        // Error level, so a broken update reaches crash reporting instead of only a
        // message the user closes.
        tracing::error!("installing the update failed: {error}");
        self.set_status(
            UpdateStatus::Errored {
                error: Arc::new(error),
                step: FailedStep::Install,
            },
            cx,
        );
        cx.emit(UpdateEvent::InstallFailed);
    }
}

/// Revalidate consent against the current manifest, including on wake. Retry
/// transient failures once. A withdrawn platform or release cancels the install.
async fn download(
    updater: Arc<Updater>,
    progress: Arc<DownloadProgress>,
) -> turnout_updater::Result<Option<VerifiedPackage>> {
    let check = match updater.check().await {
        Err(error) if error.is_transient() => updater.check().await,
        result => result,
    };
    let update = match check {
        Ok(Some(update)) => update,
        Ok(None) | Err(Error::TargetNotFound { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    updater
        .download(&update, |step| progress.record(step))
        .await
        .map(Some)
}

/// The app's one updater, for the action handlers.
struct GlobalAutoUpdater(Entity<AutoUpdater>);

impl Global for GlobalAutoUpdater {}

/// Makes `updater` the app's updater and routes the updater actions to it.
pub fn init(updater: Entity<AutoUpdater>, cx: &mut App) {
    cx.set_global(GlobalAutoUpdater(updater));
    cx.on_action(|_: &CheckForUpdates, cx| {
        with_updater(cx, |updater, cx| updater.poll(CheckType::Manual, cx));
    });
    cx.on_action(|_: &InstallUpdate, cx| with_updater(cx, AutoUpdater::install));
    cx.on_action(|_: &RestartToUpdate, cx| with_updater(cx, AutoUpdater::restart_to_update));
    cx.on_action(|_: &DismissUpdate, cx| with_updater(cx, AutoUpdater::dismiss));
}

/// The app's updater, once [`init`] has run.
#[must_use]
pub fn global(cx: &App) -> Option<Entity<AutoUpdater>> {
    cx.try_global::<GlobalAutoUpdater>()
        .map(|global| global.0.clone())
}

fn with_updater(cx: &mut App, update: impl FnOnce(&mut AutoUpdater, &mut Context<AutoUpdater>)) {
    if let Some(updater) = global(cx) {
        updater.update(cx, update);
    }
}
