//! `CartoMetro` proxy commands.

use tauri::Manager;
use turnout_backend::cartometro::{self, CartoMetroInfo, CartoMetroState};
use turnout_backend::error::CommandResult;

/// Ensures the proxy is running and returns the catalog of cities, each with the
/// tile-URL template to add as a persistent map layer.
#[tauri::command]
pub async fn start_cartometro(app: tauri::AppHandle) -> CommandResult<CartoMetroInfo> {
    cartometro::start_cartometro(app.state::<CartoMetroState>().inner()).await
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn stop_cartometro(app: tauri::AppHandle) {
    cartometro::stop_cartometro(app.state::<CartoMetroState>().inner());
}
