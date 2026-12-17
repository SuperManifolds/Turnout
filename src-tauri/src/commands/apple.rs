//! Apple Maps token commands, and the token refresher wired to the app's state,
//! settings store and events.

use std::sync::Arc;

use tauri::{Emitter, Manager};
use turnout_backend::apple_token::{AppleEvent, AppleRefresh, AppleRefresher};
use turnout_backend::error::CommandResult;
use turnout_backend::overlay::OverlayState;

use crate::settings::{self, AppStore};

const REFRESHED_EVENT: &str = "apple-token-refreshed";
const FAILED_EVENT: &str = "apple-token-refresh-failed";

/// The token refresher, working on the app's managed overlays and settings store
/// and reporting through Tauri events.
pub fn refresher(app: &tauri::AppHandle) -> AppleRefresher {
    let settings_app = app.clone();
    let events_app = app.clone();
    AppleRefresher {
        refresh: Arc::clone(&app.state::<Arc<AppleRefresh>>()),
        overlays: Arc::clone(&app.state::<Arc<OverlayState>>()),
        store: Arc::new(AppStore::new(app)),
        auto_refresh_enabled: Arc::new(move || {
            settings::load(&settings_app).network.apple_auto_refresh
        }),
        emit: Arc::new(move |event| emit(&events_app, event)),
    }
}

fn emit(app: &tauri::AppHandle, event: AppleEvent) {
    let _ = match event {
        AppleEvent::Refreshed => app.emit(REFRESHED_EVENT, ()),
        AppleEvent::RefreshFailed(message) => app.emit(FAILED_EVENT, message),
    };
}

/// Fetches fresh credentials on demand (the "Refresh now" button).
#[tauri::command]
pub async fn refresh_apple_token(app: tauri::AppHandle) -> CommandResult<()> {
    refresher(&app).refresh_once().await.map(|_| ())
}
