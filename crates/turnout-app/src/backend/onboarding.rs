//! Get started's and the notices' seams on the facade.

use turnout_app::ui::get_started::seam::{GetStartedBackend, Progress};
use turnout_app::ui::notices::seam::{FixedServer, NoticesBackend, OrmWarnings, PortProblem};
use turnout_app::ui::settings::model::{LaunchOs, LaunchSetup};
use turnout_app::ui::settings::{BoxFuture, SettingsBackend};
use turnout_backend::{Server, ServerProblem};
use turnout_settings::Onboarding;

use super::Facade;

/// The overlay group whose name the notices mention: the first map source.
const FIRST_SOURCE_ID: u32 = 1;

/// Get started's backend: the facade, and whether the tray icon showed.
pub(super) struct GetStarted {
    pub facade: Facade,
    pub tray_shown: bool,
}

impl GetStarted {
    fn settings(&self) -> turnout_settings::Settings {
        turnout_backend::Backend::settings(&self.facade)
    }
}

impl GetStartedBackend for GetStarted {
    fn progress(&self) -> Progress {
        let onboarding = self.settings().onboarding;
        Progress {
            done: onboarding.done,
            step: onboarding.step,
        }
    }

    fn save_progress(&self, progress: Progress) -> BoxFuture<Result<(), String>> {
        let onboarding = Onboarding {
            done: progress.done,
            step: progress.step,
        };
        let backend = self.facade.backend.clone();
        self.facade.writes.enqueue(move || {
            backend
                .set_onboarding(&onboarding)
                .map_err(|e| e.to_string())
        })
    }

    fn existing_user(&self) -> bool {
        self.facade.used_before()
    }

    fn banner_dismissed(&self) -> bool {
        self.settings().existing_user_banner_dismissed
    }

    fn dismiss_banner(&self) -> BoxFuture<Result<(), String>> {
        let backend = self.facade.backend.clone();
        self.facade.writes.enqueue(move || {
            backend
                .set_existing_user_banner_dismissed()
                .map_err(|e| e.to_string())
        })
    }

    fn crash_reporting(&self) -> bool {
        self.settings().network.crash_reporting
    }

    fn set_crash_reporting(&self, on: bool) -> BoxFuture<Result<(), String>> {
        let backend = self.facade.backend.clone();
        self.facade.writes.enqueue(move || {
            let mut settings = backend.settings();
            settings.network.crash_reporting = on;
            backend.set_settings(&settings).map_err(|e| e.to_string())
        })
    }

    fn os(&self) -> LaunchOs {
        super::settings::platform(std::env::consts::OS)
    }

    fn launch_setup(&self) -> BoxFuture<LaunchSetup> {
        SettingsBackend::launch_setup(&self.facade)
    }

    fn tray_shown(&self) -> bool {
        self.tray_shown
    }
}

impl NoticesBackend for Facade {
    fn port_problems(&self) -> Vec<PortProblem> {
        self.server_problems()
            .into_iter()
            .filter_map(port_problem)
            .collect()
    }

    fn orm_warnings(&self) -> OrmWarnings {
        let health = self.orm_health();
        OrmWarnings {
            slow: health.slow,
            upstream_failing: health.upstream_failing,
        }
    }

    fn camera_error(&self) -> Option<String> {
        self.writes.camera_error()
    }

    fn keep_running(&self) -> bool {
        turnout_backend::Backend::settings(self).on_close
            == turnout_settings::CloseAction::KeepRunning
    }

    fn tray_notice_shown(&self) -> bool {
        turnout_backend::Backend::settings(self).tray_notice_shown
    }

    fn set_tray_notice_shown(&self) -> Result<(), String> {
        turnout_backend::Backend::set_tray_notice_shown(self).map_err(|e| e.to_string())
    }

    fn first_source_name(&self) -> Option<String> {
        self.overlay_status()
            .groups
            .into_iter()
            .find(|group| group.id == FIRST_SOURCE_ID)
            .map(|group| group.name)
    }
}

/// A fixed server's port problem; map sources show theirs in their card.
fn port_problem(problem: ServerProblem) -> Option<PortProblem> {
    let server = match problem.server {
        Server::Orm => FixedServer::RailOverlay,
        Server::CartoMetro => FixedServer::CartoMetro,
        Server::Group(_) => return None,
    };
    Some(PortProblem {
        server,
        port: problem.port,
        reason: problem.reason,
    })
}
