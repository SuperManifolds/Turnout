//! Drains the backend's events into the views, and re-reads what the backend
//! doesn't push (layer health, NIMBY Rails activity) on a slow timer. Views
//! redraw only when what they show changed.

use std::time::Duration;

use gpui_kit::{App, AsyncApp};
use turnout_app::ui::{notices, rail, settings::AppleRefreshResult, sources};
use turnout_backend::{BackendEvent, BackendEvents};

use crate::tray;

/// How often the map sources and the preview are re-read without an event.
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Starts the event loop and the refresh timer, and keeps the map preview in
/// step with the rail overlay's options and the map sources.
pub(super) fn start(mut events: BackendEvents, cx: &mut App) {
    follow_views(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(event) = events.recv().await {
            cx.update(|cx| handle(event, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(REFRESH_INTERVAL).await;
            cx.update(refresh_all);
        }
    })
    .detach();
}

/// Refreshes the preview whenever the rail overlay's options or the map
/// sources change.
fn follow_views(cx: &mut App) {
    if let Some(rail) = rail::state(cx) {
        cx.observe(&rail, |_, cx| super::refresh_preview(cx))
            .detach();
    }
    if let Some(panel) = sources::panel(cx) {
        cx.subscribe(&panel, |_, event, cx| {
            if *event == sources::panel::SourcesEvent::Changed {
                super::refresh_preview(cx);
            }
        })
        .detach();
    }
}

fn handle(event: BackendEvent, cx: &mut App) {
    match event {
        BackendEvent::SettingsChanged(_) | BackendEvent::AppleTokenRefreshed => {
            if matches!(event, BackendEvent::AppleTokenRefreshed) {
                cx.set_global(AppleRefreshResult(Ok(())));
            }
            sources::refresh(cx);
            super::refresh_preview(cx);
        }
        BackendEvent::AppleTokenRefreshFailed(reason) => {
            tracing::warn!("Apple Maps key refresh failed: {reason}");
            cx.set_global(AppleRefreshResult(Err(reason)));
        }
        BackendEvent::ServerUnavailable(problem) => {
            tracing::warn!(
                "{:?} isn't serving port {}: {}",
                problem.server,
                problem.port,
                problem.reason
            );
            notices::refresh(cx);
            update_status(cx);
        }
        BackendEvent::OrmHealth(_) => {
            notices::refresh(cx);
            rail::refresh(cx);
            super::refresh_preview(cx);
            update_status(cx);
        }
        BackendEvent::NimbyActivity(_) => {
            rail::refresh(cx);
            sources::refresh(cx);
        }
        _ => {}
    }
}

fn refresh_all(cx: &mut App) {
    sources::refresh(cx);
    super::refresh_preview(cx);
    update_status(cx);
}

fn update_status(cx: &mut App) {
    tray::set_status(&super::status_line(cx), cx);
}
