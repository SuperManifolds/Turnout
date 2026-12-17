//! `OpenRailwayMap` renderer commands.

use tauri::Manager;
use turnout_backend::error::{CommandError, CommandResult};
use turnout_backend::orm_tiles::{self, OrmAvailability, OrmHandle};

use crate::settings;

/// The reason ORM rendering is disabled, or `None` when it is running.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn orm_disabled_reason(app: tauri::AppHandle) -> Option<String> {
    orm_tiles::disabled_reason(
        app.try_state::<OrmAvailability>().as_deref(),
        app.try_state::<OrmHandle>().as_deref(),
    )
}

/// Sets ORM display options and persists them. The renderers rebuild once against
/// the new values; the frontend reloads the ORM layer afterwards to pull fresh tiles.
#[tauri::command]
pub async fn set_orm_options(
    app: tauri::AppHandle,
    handle: tauri::State<'_, OrmHandle>,
    options: serde_json::Map<String, serde_json::Value>,
) -> CommandResult<()> {
    handle.set_orm_options(options);
    settings::save_orm_options(&app, &handle.orm_options());
    Ok(())
}

/// The current ORM option values, for the UI to initialize its controls.
#[tauri::command]
pub async fn get_orm_options(
    handle: tauri::State<'_, OrmHandle>,
) -> CommandResult<serde_json::Map<String, serde_json::Value>> {
    Ok(handle.orm_options())
}

/// The `TileJSON` URL for the current ORM options, for a NIMBY Rails map source that
/// keeps these settings whatever the app is set to later.
#[tauri::command]
pub async fn orm_tilejson_url(handle: tauri::State<'_, OrmHandle>) -> CommandResult<String> {
    Ok(handle.tilejson_url())
}

/// The port the ORM tile server bound to.
#[tauri::command]
pub async fn get_orm_port(app: tauri::AppHandle) -> CommandResult<u16> {
    // No handle means the server never started (no usable GPU); say why rather
    // than letting Tauri reject the call for unmanaged state.
    let Some(handle) = app.try_state::<OrmHandle>() else {
        let reason = orm_disabled_reason(app.clone())
            .unwrap_or_else(|| "ORM tile server not started".into());
        return Err(CommandError::Server(reason));
    };
    handle.bound_port().await
}
