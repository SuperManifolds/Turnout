//! The one channel the backend reports through. It replaces the Tauri events
//! (`settings-changed`, `apple-token-refreshed`, `apple-token-refresh-failed`);
//! the shell's own events (opening the tour or the problem report) stay in the UI.

use tokio::sync::mpsc;
use turnout_settings::Settings;

use crate::activity::SourceActivity;

/// How many events wait for the UI before new ones are dropped. Events are
/// notifications: the UI re-reads state from the backend, so a dropped one
/// costs a late refresh, never data.
const EVENT_CAPACITY: usize = 256;

/// Something the UI shows that changed inside the backend.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum BackendEvent {
    /// `set_settings` saved new preferences; the settings as now stored.
    SettingsChanged(Box<Settings>),
    /// Fresh Apple Maps credentials are applied and stored. Carries no key:
    /// the UI re-reads it from the settings.
    AppleTokenRefreshed,
    /// Refreshing the Apple Maps credentials failed several times in a row.
    AppleTokenRefreshFailed(String),
    /// A server couldn't listen on its fixed port, so its URLs aren't served.
    ServerUnavailable(ServerProblem),
    /// The ORM overlay's health changed.
    OrmHealth(OrmHealth),
    /// What NIMBY Rails fetched recently, per source.
    NimbyActivity(Vec<SourceActivity>),
}

/// Which server a [`ServerProblem`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
    Orm,
    CartoMetro,
    /// An overlay group, by id.
    Group(u32),
}

/// A server that isn't serving its fixed port. It never moves to another
/// port, since NIMBY Rails saved its URLs with this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerProblem {
    pub server: Server,
    pub port: u16,
    pub reason: String,
}

/// The ORM overlay's state as one value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrmHealth {
    /// Why the overlay can't render, or `None` while it can.
    pub disabled_reason: Option<String>,
    /// Renders are slow on this graphics card. Not measured yet: always `false`.
    pub slow: bool,
    /// The railway data server keeps failing. Not measured yet: always `false`.
    pub upstream_failing: bool,
}

/// The receiving end of the backend's events, for the UI's event loop. `recv`
/// needs no tokio context, so any executor can await it.
pub struct BackendEvents(mpsc::Receiver<BackendEvent>);

impl BackendEvents {
    /// The next event, or `None` once the backend is gone.
    pub async fn recv(&mut self) -> Option<BackendEvent> {
        self.0.recv().await
    }

    /// The next event if one is waiting.
    pub fn try_recv(&mut self) -> Option<BackendEvent> {
        self.0.try_recv().ok()
    }
}

/// The sending end, shared by everything in the backend that reports.
#[derive(Clone)]
pub(crate) struct EventSender(mpsc::Sender<BackendEvent>);

impl EventSender {
    pub(crate) fn channel() -> (Self, BackendEvents) {
        let (tx, rx) = mpsc::channel(EVENT_CAPACITY);
        (Self(tx), BackendEvents(rx))
    }

    /// Sends `event` without waiting. A full queue drops it, with a warning.
    pub(crate) fn send(&self, event: BackendEvent) {
        if let Err(mpsc::error::TrySendError::Full(event)) = self.0.try_send(event) {
            tracing::warn!("the UI is behind on backend events; dropped {event:?}");
        }
    }
}
