//! Starting the backend: the runtime, the store, and the servers in order.

use std::sync::{Arc, Mutex};

use turnout_settings::{Settings, Store, keys};

use super::events::{BackendEvent, EventSender, OrmHealth, Server, ServerProblem};
use super::{Backend, BackendConfig, BackendEvents, Inner};
use crate::apple_token::{AppleEvent, AppleRefresh, AppleRefresher};
use crate::cartometro::{self, CartoMetroState};
use crate::orm_tiles::{self, OrmAvailability, OrmHandle};
use crate::overlay::{self, AppleCreds, OverlayState};
use crate::server_core::{BindError, UnpoisonExt};
use crate::store::SettingsStore;
use crate::{crash_reporting, telemetry};

const GROUP_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
/// Names the runtime's worker threads in crash reports and profilers.
const RUNTIME_THREAD_NAME: &str = "turnout-backend";

impl Backend {
    /// Opens the settings and starts every server: the saved overlay groups,
    /// then the ORM overlay, then the Apple Maps token refresher, then
    /// `CartoMetro`. A server whose fixed port is taken isn't served anywhere
    /// else: it is listed in [`server_problems`](Self::server_problems) and
    /// reported as [`BackendEvent::ServerUnavailable`]. Fails only when the
    /// runtime can't be built.
    ///
    /// Call it from plain code, not from inside an async runtime.
    pub fn start(config: &BackendConfig) -> std::io::Result<(Self, BackendEvents)> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name(RUNTIME_THREAD_NAME)
            .build()?;
        let store = Arc::new(Store::open(&config.settings_path));
        // The launch fingerprint the next start's crash reports compare against.
        crash_reporting::record_launch(store.as_ref());
        let settings = turnout_settings::load(&store);
        let (events, receiver) = EventSender::channel();

        let (ready, pending) = tokio::sync::watch::channel(false);
        let overlays = Arc::new(OverlayState::with_apple_startup(pending));
        telemetry::app_start_span("overlay.restore", "restore saved overlays", || {
            runtime.block_on(overlay::restore_overlays(
                &overlays,
                store.as_ref(),
                &apple_creds(&settings),
            ))
        });
        let orm_availability = OrmAvailability::default();
        let orm = telemetry::app_start_span("orm.start", "start the ORM tile server", || {
            start_orm(&store, &settings, &orm_availability)
        });
        let (orm, orm_problem) = match orm {
            Ok(handle) => (Some(handle), None),
            Err(problem) => (None, problem),
        };

        let inner = Arc::new(Inner {
            store,
            overlays,
            orm,
            orm_availability,
            apple: Arc::new(AppleRefresh::new()),
            cartometro: CartoMetroState::default(),
            events,
            problems: Mutex::new(Vec::new()),
        });
        report_unserved_groups(&inner, &runtime);
        inner.report_orm_start(orm_problem);
        runtime.spawn(apple_refresher(&inner).run(ready));
        if let Err(e) = runtime.block_on(cartometro::autostart(&inner.cartometro)) {
            inner.report(ServerProblem {
                server: Server::CartoMetro,
                port: cartometro::PREFERRED_PORT,
                reason: e.to_string(),
            });
        }
        telemetry::finish_app_trace();

        let backend = Self {
            handle: runtime.handle().clone(),
            runtime: Mutex::new(Some(runtime)),
            inner,
        };
        Ok((backend, receiver))
    }
}

impl Inner {
    /// Reports the ORM server's state after its start: its port problem, if
    /// that is why it isn't running, and its health when it can't render.
    fn report_orm_start(&self, problem: Option<ServerProblem>) {
        if let Some(problem) = problem {
            self.report(problem);
        }
        let health = self.orm_health();
        if health.disabled_reason.is_some() {
            self.events.send(BackendEvent::OrmHealth(health));
        }
    }

    pub(super) fn orm_health(&self) -> OrmHealth {
        OrmHealth {
            disabled_reason: orm_tiles::disabled_reason(
                Some(&self.orm_availability),
                self.orm.as_ref(),
            ),
            upstream_failing: self.orm.as_ref().is_some_and(OrmHandle::upstream_failing),
            ..OrmHealth::default()
        }
    }
}

/// Reports every saved group the restore couldn't serve on its port.
fn report_unserved_groups(inner: &Arc<Inner>, runtime: &tokio::runtime::Runtime) {
    for group in overlay::unserved_groups(&inner.overlays) {
        inner.report(ServerProblem {
            server: Server::Group(group.id),
            port: group.port,
            reason: format!("{}: {}. Retrying.", group.name, group.reason),
        });
        let inner = Arc::downgrade(inner);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(GROUP_RETRY_INTERVAL).await;
                let Some(inner) = inner.upgrade() else { break };
                if overlay::retry_group(&inner.overlays, group.id) {
                    inner
                        .problems
                        .lock()
                        .unpoison()
                        .retain(|p| p.server != Server::Group(group.id));
                    break;
                }
            }
        });
    }
}

/// The Apple Maps token refresher, working on the backend's overlays and
/// store and reporting through its events.
pub(super) fn apple_refresher(inner: &Inner) -> AppleRefresher {
    let store = Arc::clone(&inner.store);
    let events = inner.events.clone();
    AppleRefresher {
        refresh: Arc::clone(&inner.apple),
        overlays: Arc::clone(&inner.overlays),
        store: Arc::clone(&inner.store) as Arc<dyn SettingsStore>,
        auto_refresh_enabled: Arc::new(move || {
            store
                .get(keys::APPLE_AUTO_REFRESH)
                .and_then(|value| value.as_bool())
                .unwrap_or(true)
        }),
        emit: Arc::new(move |event| {
            events.send(match event {
                AppleEvent::Refreshed => BackendEvent::AppleTokenRefreshed,
                AppleEvent::RefreshFailed(message) => {
                    BackendEvent::AppleTokenRefreshFailed(message)
                }
            });
        }),
    }
}

/// The stored Apple Maps credentials restored Apple layers are built from.
pub(super) fn apple_creds(settings: &Settings) -> AppleCreds {
    AppleCreds {
        access_key: settings.apple_access_key.clone(),
        map_version: settings.apple_map_version.clone(),
        sat_version: settings.apple_sat_version.clone(),
    }
}

/// Starts the ORM tile server with the stored base URL and options, or records
/// why it can't run.
fn start_orm(
    store: &Store,
    settings: &Settings,
    availability: &OrmAvailability,
) -> Result<OrmHandle, Option<ServerProblem>> {
    match orm_tiles::start_blocking() {
        Ok(handle) => {
            tracing::info!("ORM tile server started");
            let base = orm_tiles::resolve_base(settings.orm_base_url.as_deref());
            if base != orm_tiles::DEFAULT_ORM_BASE {
                handle.set_base_url(base);
            }
            handle.set_orm_options(turnout_settings::orm_options(store));
            Ok(handle)
        }
        Err(e) => {
            availability.set_disabled(e.to_string());
            // bind_with_retry reports a failed bind to Sentry.
            let Some(bind) = e.downcast_ref::<BindError>() else {
                tracing::error!("ORM tiles failed: {e}");
                return Err(None);
            };
            Err(Some(ServerProblem {
                server: Server::Orm,
                port: bind.port,
                reason: bind.to_string(),
            }))
        }
    }
}
