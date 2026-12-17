//! Overlay group and layer commands.

use std::sync::Arc;

use tauri::Manager;
use tauri_plugin_dialog::DialogExt;
use turnout_backend::error::CommandResult;
use turnout_backend::overlay::{self, AppleCreds, OverlayState, OverlayStatus};
use turnout_backend::{arcgis, wms, wmts};

use crate::settings::{self, AppStore};

/// The app's overlay groups.
fn overlays(app: &tauri::AppHandle) -> Arc<OverlayState> {
    Arc::clone(&app.state::<Arc<OverlayState>>())
}

#[tauri::command]
pub async fn pick_kmz_file(app: tauri::AppHandle) -> Option<String> {
    let path = app
        .dialog()
        .file()
        .add_filter(
            "Overlay files",
            &["kmz", "kml", "shp", "geojson", "json", "mbtiles"],
        )
        .blocking_pick_file()?;
    Some(path.to_string())
}

#[tauri::command]
pub async fn create_group(app: tauri::AppHandle, name: String) -> CommandResult<OverlayStatus> {
    overlay::create_group(&overlays(&app), &AppStore::new(&app), name).await
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn remove_group(app: tauri::AppHandle, group_id: u32) -> OverlayStatus {
    overlay::remove_group(&overlays(&app), &AppStore::new(&app), group_id)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn reorder_group(app: tauri::AppHandle, group_id: u32, direction: String) -> OverlayStatus {
    overlay::reorder_group(&overlays(&app), &AppStore::new(&app), group_id, &direction)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn rename_group(app: tauri::AppHandle, group_id: u32, name: String) -> OverlayStatus {
    overlay::rename_group(&overlays(&app), &AppStore::new(&app), group_id, name)
}

#[tauri::command]
pub async fn add_overlay(
    app: tauri::AppHandle,
    path: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    overlay::add_overlay(&overlays(&app), &AppStore::new(&app), path, group_id).await
}

#[tauri::command]
pub async fn fetch_wms_layers(url: String) -> Result<Vec<wms::WmsLayerInfo>, String> {
    wms::get_capabilities(&url).await
}

#[tauri::command]
pub async fn add_wms_layer(
    app: tauri::AppHandle,
    url: String,
    layer_name: String,
    display_name: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    overlay::add_wms_layer(
        &overlays(&app),
        &AppStore::new(&app),
        url,
        layer_name,
        display_name,
        group_id,
    )
    .await
}

#[tauri::command]
pub async fn fetch_arcgis_services(url: String) -> Result<Vec<arcgis::ArcGisServiceInfo>, String> {
    arcgis::list_services(&url).await
}

#[tauri::command]
pub async fn add_arcgis_layer(
    app: tauri::AppHandle,
    url: String,
    service_name: String,
    display_name: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    overlay::add_arcgis_layer(
        &overlays(&app),
        &AppStore::new(&app),
        url,
        service_name,
        display_name,
        group_id,
    )
    .await
}

#[tauri::command]
pub async fn fetch_wmts_layers(url: String) -> Result<Vec<wmts::WmtsLayerInfo>, String> {
    wmts::get_capabilities(&url).await
}

#[tauri::command]
pub async fn add_xyz_layer(
    app: tauri::AppHandle,
    url_template: String,
    display_name: String,
    group_id: Option<u32>,
    kind: Option<String>,
) -> CommandResult<OverlayStatus> {
    overlay::add_xyz_layer(
        &overlays(&app),
        &AppStore::new(&app),
        url_template,
        display_name,
        group_id,
        kind,
    )
    .await
}

#[tauri::command]
pub async fn add_mbtiles_layer(
    app: tauri::AppHandle,
    path: String,
    display_name: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    overlay::add_mbtiles_layer(
        &overlays(&app),
        &AppStore::new(&app),
        path,
        display_name,
        group_id,
    )
    .await
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn move_layer(
    app: tauri::AppHandle,
    layer_id: u32,
    from_group_id: u32,
    to_group_id: u32,
) -> CommandResult<OverlayStatus> {
    overlay::move_layer(
        &overlays(&app),
        &AppStore::new(&app),
        layer_id,
        from_group_id,
        to_group_id,
    )
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn remove_overlay(app: tauri::AppHandle, group_id: u32, layer_id: u32) -> OverlayStatus {
    overlay::remove_overlay(&overlays(&app), &AppStore::new(&app), group_id, layer_id)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn rename_layer(
    app: tauri::AppHandle,
    group_id: u32,
    layer_id: u32,
    name: String,
) -> OverlayStatus {
    overlay::rename_layer(
        &overlays(&app),
        &AppStore::new(&app),
        group_id,
        layer_id,
        name,
    )
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn set_group_visible(app: tauri::AppHandle, group_id: u32, visible: bool) -> OverlayStatus {
    overlay::set_group_visible(&overlays(&app), &AppStore::new(&app), group_id, visible)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn reorder_layer(
    app: tauri::AppHandle,
    group_id: u32,
    layer_id: u32,
    direction: String,
) -> OverlayStatus {
    overlay::reorder_layer(
        &overlays(&app),
        &AppStore::new(&app),
        group_id,
        layer_id,
        &direction,
    )
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn set_layer_visible(
    app: tauri::AppHandle,
    group_id: u32,
    layer_id: u32,
    visible: bool,
) -> OverlayStatus {
    overlay::set_layer_visible(
        &overlays(&app),
        &AppStore::new(&app),
        group_id,
        layer_id,
        visible,
    )
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn set_layer_opacity(
    app: tauri::AppHandle,
    group_id: u32,
    layer_id: u32,
    opacity: f32,
) -> OverlayStatus {
    overlay::set_layer_opacity(
        &overlays(&app),
        &AppStore::new(&app),
        group_id,
        layer_id,
        opacity,
    )
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn update_apple_urls(
    app: tauri::AppHandle,
    access_key: String,
    map_version: Option<String>,
    sat_version: Option<String>,
) -> OverlayStatus {
    overlay::apply_apple_credentials(
        &overlays(&app),
        &access_key,
        map_version.as_deref(),
        sat_version.as_deref(),
    )
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_overlay_status(app: tauri::AppHandle) -> OverlayStatus {
    overlay::get_overlay_status(&overlays(&app))
}

#[tauri::command]
pub async fn restore_overlays(app: tauri::AppHandle) -> OverlayStatus {
    let settings = settings::load(&app);
    let apple = AppleCreds {
        access_key: settings.apple_access_key,
        map_version: settings.apple_map_version,
        sat_version: settings.apple_sat_version,
    };
    overlay::restore_overlays(&overlays(&app), &AppStore::new(&app), &apple).await
}
