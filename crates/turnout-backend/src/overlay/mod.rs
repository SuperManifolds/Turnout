use std::sync::Mutex;

use serde::Serialize;

use crate::cartometro;
use crate::error::{CommandError, CommandResult};
use crate::orm_tiles;
use crate::server_core::UnpoisonExt;
use crate::store::SettingsStore;
use crate::tile_server::{self, LayerKind, LayerProblem, SourceDef};
use crate::wms;

mod persist;

pub use persist::{AppleCreds, SavedLayer};
use persist::{
    HeldEntry, StoredGroup, StoredOverlays, load_saved, plan_group_ids, restore_layers, save_groups,
};

pub struct OverlayState {
    apple_ready: Option<tokio::sync::watch::Receiver<bool>>,
    groups: Mutex<Vec<TileGroup>>,
    saving: Mutex<()>,
    save_error: Mutex<Option<String>>,
    /// Stored groups this session can't read, written back in place.
    held_groups: Mutex<Vec<HeldEntry>>,
    /// The id the next new group gets. Only ever grows, and is saved with the
    /// groups, so an id (and its port) is never handed out twice.
    next_group_id: Mutex<u32>,
}

/// A stored group the restore couldn't serve on its fixed port. It stays saved
/// and is never moved to another port.
#[derive(Clone, Debug)]
pub struct UnservedGroup {
    pub id: u32,
    pub name: String,
    pub port: u16,
    pub reason: String,
}

struct WaitingPort {
    reason: String,
    /// Preserve legacy fields when another source is edited while this one waits.
    raw: serde_json::Value,
    restored_layers: Vec<serde_json::Value>,
}

struct TileGroup {
    id: u32,
    name: String,
    handle: tile_server::ServerHandle,
    /// Bind failure while waiting for the group's fixed port.
    waiting: Option<WaitingPort>,
    /// Stored layers this build can't read, written back unchanged where they were.
    held_layers: Vec<HeldEntry>,
}


#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LayerInfo {
    pub id: u32,
    pub name: String,
    pub kind: LayerKind,
    pub visible: bool,
    pub opacity: f32,
    /// West, south, east, north in degrees, as in `TileJSON`.
    pub bbox: [f64; 4],
    /// Why the layer isn't drawing, or `None` while it is.
    pub problem: Option<LayerProblem>,
    pub source_url: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GroupInfo {
    pub id: u32,
    pub name: String,
    pub tile_url: String,
    pub tilejson_url: String,
    pub layers: Vec<LayerInfo>,
    /// Stored layers this build cannot read, preserved on save.
    pub held_layer_count: usize,
    /// Changes with the pixels served, including runtime Apple URL refreshes.
    pub generation: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OverlayStatus {
    /// Only groups with live listeners, safe for preview and link consumers.
    pub groups: Vec<GroupInfo>,
    /// Editable groups waiting for a fixed port, with their list positions.
    pub waiting: Vec<WaitingGroup>,
    /// Stored entries without a served group or a reported port conflict.
    pub held_group_count: usize,
    /// Last failed save. Editing any source retries all pending changes.
    pub save_error: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct WaitingGroup {
    pub index: usize,
    pub port: u16,
    pub group: GroupInfo,
}

impl OverlayStatus {
    fn saved(self) -> CommandResult<Self> {
        if let Some(error) = self.save_error {
            return Err(CommandError::Io(error));
        }
        Ok(self)
    }
}

impl OverlayState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            apple_ready: None,
            groups: Mutex::new(Vec::new()),
            saving: Mutex::new(()),
            save_error: Mutex::new(None),
            held_groups: Mutex::new(Vec::new()),
            next_group_id: Mutex::new(0),
        }
    }

    pub(crate) fn with_apple_startup(ready: tokio::sync::watch::Receiver<bool>) -> Self {
        Self {
            apple_ready: Some(ready),
            ..Self::new()
        }
    }

    /// A new group's id and port: the next id at or above the high-water mark
    /// that has a port, or `None` once the port range is used up.
    fn allocate_group(&self) -> Option<(u32, u16)> {
        let mut next = self.next_group_id.lock().unpoison();
        while *next <= MAX_GROUP_ID {
            let id = *next;
            *next += 1;
            if let Some(port) = port_for_id(id) {
                return Some((id, port));
            }
        }
        None
    }

    /// Stops every group and forgets the held entries, before a restore.
    fn clear(&self) {
        for g in self.groups.lock().unpoison().drain(..) {
            let _ = g.handle.shutdown_tx.send(true);
        }
        self.held_groups.lock().unpoison().clear();
    }

    /// Keeps a stored group entry this session doesn't serve, to write it back.
    fn hold_group(&self, index: usize, raw: serde_json::Value) {
        self.held_groups
            .lock()
            .unpoison()
            .push(HeldEntry::new(index, raw));
    }

    /// Serves a restored group from `handle`, with its layers rebuilt.
    fn add_restored(
        &self,
        id: u32,
        group: persist::SavedGroup,
        handle: tile_server::ServerHandle,
        waiting: Option<String>,
        apple: &AppleCreds,
    ) {
        if let Some(ready) = &self.apple_ready {
            let _ = handle.state.apple_ready.set(ready.clone());
        }
        restore_layers(&handle, &group, apple);
        let waiting = waiting.map(|reason| WaitingPort {
            reason,
            raw: group.raw,
            restored_layers: persist::layer_values(&handle),
        });
        self.groups.lock().unpoison().push(TileGroup {
            id,
            name: group.name,
            handle,
            waiting,
            held_layers: group.held_layers,
        });
    }
}

impl Default for OverlayState {
    fn default() -> Self {
        Self::new()
    }
}

/// Fixed ports of other servers that fall inside the group range (base + id).
const RESERVED_PORTS: [u16; 2] = [orm_tiles::PREFERRED_PORT, cartometro::PREFERRED_PORT];
/// A group whose port would be a reserved one serves this far above it instead,
/// so the ORM overlay keeps the port its saved NIMBY Rails URL points at.
const RELOCATED_PORT_OFFSET: u16 = 1000;
/// The largest group id with a port in range.
const MAX_GROUP_ID: u32 = (u16::MAX - tile_server::PREFERRED_PORT) as u32;

/// The port group `id` serves on: `PREFERRED_PORT + id`, moved up by
/// [`RELOCATED_PORT_OFFSET`] when that is a reserved port. `None` when the id has
/// no port: past the top of the port range, or on the port a relocated group
/// moved to, which stays that group's.
fn port_for_id(id: u32) -> Option<u16> {
    let port = u16::try_from(id)
        .ok()?
        .checked_add(tile_server::PREFERRED_PORT)?;
    if RESERVED_PORTS.contains(&port) {
        return port.checked_add(RELOCATED_PORT_OFFSET);
    }
    if RESERVED_PORTS
        .iter()
        .any(|&reserved| reserved.checked_add(RELOCATED_PORT_OFFSET) == Some(port))
    {
        return None;
    }
    Some(port)
}

/// The error a new group gets once every id with a port has been handed out.
fn no_group_port() -> CommandError {
    CommandError::Server("No free tile-server port is left for a new group".into())
}


// --- Operations ---

pub async fn create_group(
    state: &OverlayState,
    store: &dyn SettingsStore,
    name: String,
) -> CommandResult<OverlayStatus> {
    let (group_id, port) = state.allocate_group().ok_or_else(no_group_port)?;

    let handle = tile_server::start(port)
        .await
        .map_err(|e| CommandError::Server(format!("Failed to start tile server: {e}")))?;

    let mut groups = state.groups.lock().unpoison();
    groups.push(TileGroup {
        id: group_id,
        name,
        handle,
        waiting: None,
        held_layers: Vec::new(),
    });
    drop(groups);
    save_groups(state, store).saved()
}

pub fn remove_group(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
) -> OverlayStatus {
    let mut groups = state.groups.lock().unpoison();
    if let Some(idx) = groups.iter().position(|g| g.id == group_id) {
        let group = groups.remove(idx);
        let _ = group.handle.shutdown_tx.send(true);
    }
    drop(groups);
    save_groups(state, store)
}

pub fn reorder_group(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    direction: &str,
) -> OverlayStatus {
    let mut groups = state.groups.lock().unpoison();
    if let Some(idx) = groups.iter().position(|g| g.id == group_id) {
        match direction {
            "up" if idx > 0 => { groups.swap(idx, idx - 1); }
            "down" if idx + 1 < groups.len() => { groups.swap(idx, idx + 1); }
            _ => {}
        }
    }
    drop(groups);
    save_groups(state, store)
}

pub fn rename_group(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    name: String,
) -> OverlayStatus {
    let mut groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter_mut().find(|g| g.id == group_id) {
        group.name = name;
    }
    drop(groups);
    save_groups(state, store)
}

pub async fn add_overlay(
    state: &OverlayState,
    store: &dyn SettingsStore,
    path: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    let kind = kind_for_extension(&path);
    if kind == LayerKind::MbTiles {
        let display_name = std::path::Path::new(&path)
            .file_stem()
            .map_or_else(|| "MBTiles".into(), |s| s.to_string_lossy().to_string());
        return add_mbtiles_layer(state, store, path, display_name, group_id).await;
    }

    let data = parse_overlay_file(&path, kind)?;
    let name = data.name.clone().unwrap_or_else(|| {
        std::path::Path::new(&path).file_stem().map_or_else(
            || "Overlay".to_owned(),
            |s| s.to_string_lossy().into_owned(),
        )
    });
    let file = tile_server::FileLayer::geometry(data, Some(path), kind)
        .ok_or_else(|| CommandError::Invalid("File contains no geometry or overlays".into()))?;
    ensure_group_exists(state, store, group_id).await?;

    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, group_id)?;
    group.handle.add_file(file, name);
    drop(groups);
    save_groups(state, store).saved()
}

pub async fn add_wms_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    url: String,
    layer_name: String,
    display_name: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    let crs = wms::layer_crs(&url, &layer_name).await.unwrap_or_else(|e| {
        tracing::warn!("WMS {url} layer {layer_name}: {e}; requesting {}", wms::DEFAULT_CRS);
        wms::DEFAULT_CRS.to_owned()
    });
    ensure_group_exists(state, store, group_id).await?;

    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, group_id)?;
    group.handle.add_wms_layer(url, layer_name, crs, display_name);
    drop(groups);
    save_groups(state, store).saved()
}

pub async fn add_arcgis_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    url: String,
    service_name: String,
    display_name: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    ensure_group_exists(state, store, group_id).await?;

    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, group_id)?;
    group.handle.add_arcgis_layer(url, service_name, display_name);
    drop(groups);
    save_groups(state, store).saved()
}

pub async fn add_xyz_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    url_template: String,
    display_name: String,
    group_id: Option<u32>,
    kind: Option<String>,
) -> CommandResult<OverlayStatus> {
    ensure_group_exists(state, store, group_id).await?;

    let layer_kind = match kind.as_deref() {
        Some("wmts") => LayerKind::Wmts,
        Some("apple") => LayerKind::Apple,
        Some("bing") => LayerKind::Bing,
        _ => LayerKind::Xyz,
    };
    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, group_id)?;
    group.handle.add_xyz_layer_with_kind(url_template, display_name, layer_kind);
    drop(groups);
    save_groups(state, store).saved()
}

pub async fn add_mbtiles_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    path: String,
    display_name: String,
    group_id: Option<u32>,
) -> CommandResult<OverlayStatus> {
    ensure_group_exists(state, store, group_id).await?;

    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, group_id)?;
    group.handle.add_mbtiles_layer(path, display_name)?;
    drop(groups);
    save_groups(state, store).saved()
}

/// Load a replacement without holding the groups lock or changing a working
/// layer. Keep the id, display settings, order and source link intact.
pub(crate) fn relink_file(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer_id: u32,
    path: String,
) -> CommandResult<OverlayStatus> {
    let kind = kind_for_extension(&path);
    let file = if kind == LayerKind::MbTiles {
        tile_server::FileLayer::mbtiles(path)?
    } else {
        let data = parse_overlay_file(&path, kind)?;
        tile_server::FileLayer::geometry(data, Some(path), kind)
            .ok_or_else(|| CommandError::Invalid("File contains no geometry or overlays".into()))?
    };
    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, Some(group_id))?;
    group.handle.relink_file(layer_id, file)?;
    drop(groups);
    save_groups(state, store).saved()
}

pub fn move_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    layer_id: u32,
    from_group_id: u32,
    to_group_id: u32,
) -> CommandResult<OverlayStatus> {
    let groups = state.groups.lock().unpoison();

    let from = groups.iter().find(|g| g.id == from_group_id)
        .ok_or_else(|| CommandError::NotFound("Source group not found".into()))?;
    let to = groups.iter().find(|g| g.id == to_group_id)
        .ok_or_else(|| CommandError::NotFound("Destination group not found".into()))?;

    let (layer, runtime, health) = from
        .handle
        .take_layer(layer_id)
        .ok_or_else(|| CommandError::NotFound("Layer not found in source group".into()))?;
    to.handle.insert_layer(layer, runtime, health);

    drop(groups);
    save_groups(state, store).saved()
}

pub fn remove_overlay(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer_id: u32,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter().find(|g| g.id == group_id) {
        group.handle.remove_layer(layer_id);
    }
    drop(groups);
    save_groups(state, store)
}

pub fn rename_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer_id: u32,
    name: String,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter().find(|g| g.id == group_id) {
        group.handle.rename_layer(layer_id, name);
    }
    drop(groups);
    save_groups(state, store)
}

pub fn set_group_visible(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    visible: bool,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter().find(|g| g.id == group_id) {
        group.handle.set_all_visible(visible);
    }
    drop(groups);
    save_groups(state, store)
}

pub fn reorder_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer_id: u32,
    direction: &str,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter().find(|g| g.id == group_id) {
        match direction {
            "up" => { group.handle.move_layer_up(layer_id); }
            "down" => { group.handle.move_layer_down(layer_id); }
            _ => {}
        }
    }
    drop(groups);
    save_groups(state, store)
}

pub fn set_layer_visible(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer_id: u32,
    visible: bool,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter().find(|g| g.id == group_id) {
        group.handle.set_layer_visible(layer_id, visible);
    }
    drop(groups);
    save_groups(state, store)
}

pub fn set_layer_opacity(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer_id: u32,
    opacity: f32,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    if let Some(group) = groups.iter().find(|g| g.id == group_id) {
        group.handle.set_layer_opacity(layer_id, opacity);
    }
    drop(groups);
    save_groups(state, store)
}

/// Rewrites every live Apple layer's tile URL with a fresh access key and per-kind
/// version. Shared by the manual `update_apple_urls` command and the automatic
/// token refresher. It does NOT persist: the token is not part of the saved layer
/// (only the `sat` flag is), so there is nothing new to write — and the refresher
/// runs at startup before the overlays are restored, so a save here would persist
/// the still-empty group set over the saved overlays and wipe them.
pub fn apply_apple_credentials(
    state: &OverlayState,
    access_key: &str,
    map_version: Option<&str>,
    sat_version: Option<&str>,
) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    for group in groups.iter() {
        let layers = group.handle.state.layers.read().unpoison();
        // Read whether each Apple layer is satellite straight from its definition —
        // no URL parsing, since the source records it.
        let apple_layers: Vec<(u32, bool)> = layers.iter().filter_map(|l| match &l.source {
            tile_server::SourceDef::Apple { sat } => Some((l.id, *sat)),
            _ => None,
        }).collect();
        drop(layers);

        for (id, is_sat) in apple_layers {
            let ver = if is_sat { sat_version } else { map_version };
            let Some(ver) = ver else { continue };
            let url = turnout_core::geo::apple_tile_url(access_key, ver, is_sat);
            group.handle.update_apple_url(id, url);
        }
    }
    build_status(state, &groups)
}

/// When NIMBY Rails last read each served group, by group id.
pub fn nimby_activity(state: &OverlayState) -> Vec<(u32, tile_server::NimbyActivity)> {
    let groups = state.groups.lock().unpoison();
    groups
        .iter()
        .map(|group| (group.id, group.handle.nimby_activity()))
        .collect()
}

/// The stored groups the last restore couldn't serve because their port was taken.
pub fn unserved_groups(state: &OverlayState) -> Vec<UnservedGroup> {
    state
        .groups
        .lock()
        .unpoison()
        .iter()
        .filter_map(|group| {
            Some(UnservedGroup {
                id: group.id,
                name: group.name.clone(),
                port: group.handle.port,
                reason: group.waiting.as_ref()?.reason.clone(),
            })
        })
        .collect()
}

/// A layer's stored form, to put it back later with [`restore_layer`]. `None`
/// when there is no such layer or it can't be saved (a file layer without a path).
pub fn saved_layer(state: &OverlayState, group_id: u32, layer_id: u32) -> Option<SavedLayer> {
    let groups = state.groups.lock().unpoison();
    let group = groups.iter().find(|g| g.id == group_id)?;
    let layers = group.handle.state.layers.read().unpoison();
    layers
        .iter()
        .find(|l| l.id == layer_id)
        .and_then(persist::saved_layer)
}

/// Adds a layer from its stored form to the end of group `group_id`, as a
/// restore would, and saves.
pub fn restore_layer(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: u32,
    layer: &SavedLayer,
    apple: &AppleCreds,
) -> CommandResult<OverlayStatus> {
    let groups = state.groups.lock().unpoison();
    let group = find_group(&groups, Some(group_id))?;
    persist::restore_layer(&group.handle, layer, apple);
    drop(groups);
    save_groups(state, store).saved()
}

pub fn get_overlay_status(state: &OverlayState) -> OverlayStatus {
    let groups = state.groups.lock().unpoison();
    build_status(state, &groups)
}

/// Replaces the live groups with the ones saved in `store`, rebuilding Apple
/// layer URLs from `apple`.
pub async fn restore_overlays(
    state: &OverlayState,
    store: &dyn SettingsStore,
    apple: &AppleCreds,
) -> OverlayStatus {
    let stored = load_saved(store);
    restore_groups(state, stored, apple, tile_server::start).await;

    let groups = state.groups.lock().unpoison();
    build_status(state, &groups)
}

/// Replaces the live groups with the stored ones, starting each group's server
/// with `start`. Keep unreadable entries and groups without an id in the
/// store. A group waiting for its fixed port remains editable.
async fn restore_groups<F, Fut>(
    state: &OverlayState,
    stored: StoredOverlays,
    apple: &AppleCreds,
    start: F,
) where
    F: Fn(u16) -> Fut,
    Fut: std::future::Future<
            Output = Result<tile_server::ServerHandle, crate::server_core::BindError>,
        >,
{
    state.clear();
    let (ids, next_id) = plan_group_ids(&stored);

    // Reserve ids above every restored one BEFORE binding any server, so a
    // concurrent `add_overlay`/`create_group` during the awaits below cannot hand
    // out a colliding id — and therefore a colliding port — for a new group.
    {
        let mut next = state.next_group_id.lock().unpoison();
        *next = (*next).max(next_id);
    }

    for (index, (entry, id)) in stored.groups.into_iter().zip(ids).enumerate() {
        let group = match entry {
            StoredGroup::Readable(group) => group,
            StoredGroup::Unreadable(raw) => {
                state.hold_group(index, raw);
                continue;
            }
        };
        let Some((id, port)) = id.and_then(|id| Some((id, port_for_id(id)?))) else {
            tracing::error!(
                "overlay group '{}' has no free id with a port; keeping it saved, unserved",
                group.name
            );
            state.hold_group(index, group.raw);
            continue;
        };
        let (handle, waiting) = match start(port).await {
            Ok(handle) => (handle, None),
            Err(error) => {
                tracing::warn!("{}: {error}, retrying", group.name);
                (tile_server::detached(port), Some(error.to_string()))
            }
        };
        state.add_restored(id, group, handle, waiting, apple);
    }
}

/// A group deleted while waiting must never start a listener.
pub(crate) fn retry_group(state: &OverlayState, id: u32) -> bool {
    let mut groups = state.groups.lock().unpoison();
    let Some(group) = groups.iter_mut().find(|g| g.id == id) else {
        return true;
    };
    if group.waiting.is_some() {
        if group.handle.try_serve().is_err() {
            return false;
        }
        group.waiting = None;
        tracing::info!(port = group.handle.port, "Map source is serving again");
    }
    true
}

// --- Helpers ---

async fn ensure_group_exists(
    state: &OverlayState,
    store: &dyn SettingsStore,
    group_id: Option<u32>,
) -> CommandResult<()> {
    let has_target = {
        let groups = state.groups.lock().unpoison();
        match group_id {
            Some(id) => groups.iter().any(|g| g.id == id),
            None => !groups.is_empty(),
        }
    };

    if has_target {
        return Ok(());
    }

    let (gid, port) = state.allocate_group().ok_or_else(no_group_port)?;

    let handle = tile_server::start(port)
        .await
        .map_err(|e| CommandError::Server(format!("Failed to start tile server: {e}")))?;
    let mut groups = state.groups.lock().unpoison();
    if group_id.is_none() && groups.is_empty()
        || group_id.is_some() && !groups.iter().any(|g| g.id == group_id.expect("checked"))
    {
        groups.push(TileGroup {
            id: gid,
            name: "Default".to_string(),
            handle,
            waiting: None,
            held_layers: Vec::new(),
        });
        drop(groups);
        // Save the new group and the advanced id mark right away, so its id is
        // never handed out again even if the add that needed it fails.
        save_groups(state, store).saved()?;
    } else {
        let _ = handle.shutdown_tx.send(true);
    }
    Ok(())
}

fn parse_overlay_file(path: &str, kind: LayerKind) -> CommandResult<turnout_core::kml::OverlayData> {
    match kind {
        LayerKind::Shp => turnout_core::shapefile_reader::parse_shapefile(std::path::Path::new(path))
            .map_err(|e| CommandError::Parse(e.to_string())),
        LayerKind::GeoJson => {
            let text =
                std::fs::read_to_string(path).map_err(|e| CommandError::Io(e.to_string()))?;
            turnout_core::geojson_reader::parse_geojson(&text).map_err(|_| {
                CommandError::Parse(
                    "This GeoJSON is damaged or incomplete. Export it again.".into(),
                )
            })
        }
        _ => {
            let bytes = std::fs::read(path).map_err(|e| CommandError::Io(e.to_string()))?;
            let kmz = std::path::Path::new(path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("kmz"));
            let invalid = || {
                CommandError::Parse(if kmz {
                    "Invalid KMZ archive. Export the map as KMZ again.".into()
                } else {
                    "This KML is damaged or incomplete. Export it again.".into()
                })
            };
            let data = turnout_core::kml::parse_kmz(&bytes).map_err(|_| invalid())?;
            if kmz
                && !bytes.starts_with(b"PK")
                && data.placemarks.is_empty()
                && data.ground_overlays.is_empty()
            {
                return Err(invalid());
            }
            Ok(data)
        }
    }
}

fn kind_for_extension(path: &str) -> LayerKind {
    match std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "mbtiles" => LayerKind::MbTiles,
        "shp" => LayerKind::Shp,
        "geojson" | "json" => LayerKind::GeoJson,
        _ => LayerKind::Kmz,
    }
}




fn find_group(groups: &[TileGroup], group_id: Option<u32>) -> CommandResult<&TileGroup> {
    match group_id {
        Some(id) => groups.iter().find(|g| g.id == id).ok_or_else(|| CommandError::NotFound("Group not found".into())),
        None => groups.first().ok_or_else(|| CommandError::NotFound("No groups exist".into())),
    }
}

fn build_status(state: &OverlayState, groups: &[TileGroup]) -> OverlayStatus {
    let held = state.held_groups.lock().unpoison().len();
    let mut status = OverlayStatus {
        held_group_count: held,
        save_error: state.save_error.lock().unpoison().clone(),
        groups: Vec::new(),
        waiting: Vec::new(),
    };
    for (index, g) in groups.iter().enumerate() {
        let group = group_info(g);
        if g.waiting.is_some() {
            status.waiting.push(WaitingGroup {
                index,
                port: g.handle.port,
                group,
            });
        } else {
            status.groups.push(group);
        }
    }
    status
}

fn group_info(g: &TileGroup) -> GroupInfo {
    let layers = g.handle.state.layers.read().unpoison();
    let health = g.handle.state.health.lock().unpoison();
    GroupInfo {
        id: g.id,
        held_layer_count: g.held_layers.len(),
        generation: g.handle.generation(),
        name: g.name.clone(),
        tile_url: format!("http://127.0.0.1:{}/{{z}}/{{x}}/{{y}}", g.handle.port),
        tilejson_url: format!("http://127.0.0.1:{}/tilejson.json", g.handle.port),
        layers: layers
            .iter()
            .map(|l| {
                let source_url = match &l.source {
                    SourceDef::Xyz { url_template }
                    | SourceDef::Wmts { url_template }
                    | SourceDef::Bing { url_template } => Some(url_template.clone()),
                    // A reprojected layer's raw images don't line up with tiles,
                    // so only a Web Mercator one has a source URL to download.
                    SourceDef::Wms {
                        base_url,
                        layer_name,
                        crs,
                    } if crate::reproject::is_web_mercator(crs) => Some(format!(
                        "{base_url}?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS={layer_name}\
                                 &SRS={crs}&FORMAT=image/png&WIDTH=256&HEIGHT=256&BBOX={{bbox}}"
                    )),
                    _ => None,
                };
                LayerInfo {
                    id: l.id,
                    name: l.name.clone(),
                    kind: l.kind(),
                    visible: l.visible,
                    opacity: l.opacity,
                    bbox: [l.bbox.0, l.bbox.1, l.bbox.2, l.bbox.3],
                    problem: health.get(&l.id).and_then(|h| h.problem.clone()),
                    source_url,
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use persist::tests::{block_on, fixture, restore_detached, restore_into, saved_store, stored};
    use serde_json::json;

    const NEXT_ID_KEY: &str = "overlay_next_group_id";

    fn group_ports(state: &OverlayState) -> Vec<(u32, u16)> {
        state
            .groups
            .lock()
            .unpoison()
            .iter()
            .filter(|g| g.waiting.is_none())
            .map(|g| (g.id, g.handle.port))
            .collect()
    }

    fn add_detached_group(state: &OverlayState) -> u32 {
        let (id, port) = state.allocate_group().expect("a free id");
        let group = TileGroup {
            id,
            name: "New".into(),
            handle: tile_server::detached(port),
            waiting: None,
            held_layers: Vec::new(),
        };
        state.groups.lock().unpoison().push(group);
        id
    }

    fn remove_detached_group(state: &OverlayState, id: u32) {
        state.groups.lock().unpoison().retain(|g| g.id != id);
    }

    #[test]
    fn group_ports_avoid_the_fixed_servers() {
        let ports: Vec<u16> = (0..=MAX_GROUP_ID).filter_map(port_for_id).collect();
        assert!(ports.iter().all(|p| !RESERVED_PORTS.contains(p)));
        assert_eq!(ports.iter().collect::<HashSet<_>>().len(), ports.len(), "every group gets its own port");
    }

    #[test]
    fn only_clashing_groups_move() {
        assert_eq!(port_for_id(0), Some(17853));
        assert_eq!(
            port_for_id(1),
            Some(18854),
            "17854 is the ORM overlay's port"
        );
        assert_eq!(port_for_id(2), Some(17855));
        assert_eq!(port_for_id(119), Some(18972), "17972 is CartoMetro's port");
    }

    #[test]
    fn the_relocated_ports_stay_with_groups_1_and_119() {
        assert_eq!(port_for_id(1001), None, "18854 is group 1's");
        assert_eq!(port_for_id(1119), None, "18972 is group 119's");
        assert_eq!(port_for_id(MAX_GROUP_ID), Some(u16::MAX));
        assert_eq!(port_for_id(MAX_GROUP_ID + 1), None);
    }

    #[test]
    fn fixture_groups_1_and_119_serve_on_their_relocated_ports() {
        let state = restore_detached(stored(&fixture()));
        assert_eq!(
            group_ports(&state),
            vec![(0, 17853), (1, 18854), (2, 17855), (119, 18972), (5, 17858)]
        );
        let status = get_overlay_status(&state);
        let urls: Vec<&str> = status
            .groups
            .iter()
            .map(|g| g.tilejson_url.as_str())
            .collect();
        assert_eq!(urls[1], "http://127.0.0.1:18854/tilejson.json");
        assert_eq!(urls[3], "http://127.0.0.1:18972/tilejson.json");
        assert_eq!(
            status.groups[3].tile_url,
            "http://127.0.0.1:18972/{z}/{x}/{y}"
        );
    }

    #[test]
    fn a_new_group_skips_the_ports_relocated_groups_use() {
        let state = OverlayState::new();
        *state.next_group_id.lock().unpoison() = 1001;
        assert_eq!(state.allocate_group(), Some((1002, 18855)));
        *state.next_group_id.lock().unpoison() = MAX_GROUP_ID + 1;
        assert_eq!(state.allocate_group(), None, "no port left");
    }

    #[test]
    fn the_id_mark_survives_restarts_so_a_deleted_groups_port_is_never_reused() {
        // Session 1 opens a v0.8.0 store, adds a group, then deletes it and 119.
        let store = fixture();
        let state = restore_detached(stored(&store));
        assert_eq!(add_detached_group(&state), 120);
        remove_detached_group(&state, 120);
        remove_detached_group(&state, 119);
        let store = saved_store(&state, store);
        assert_eq!(store[NEXT_ID_KEY], json!(121));

        // Session 2: the newest surviving group is 5, but ids continue above 120.
        let state = restore_detached(stored(&store));
        assert_eq!(group_ports(&state).iter().map(|(id, _)| *id).max(), Some(5));
        assert_eq!(add_detached_group(&state), 121);
        let store = saved_store(&state, store);

        // Session 3, after deleting everything: still no reuse.
        let state = restore_detached(stored(&store));
        for (id, _) in group_ports(&state) {
            remove_detached_group(&state, id);
        }
        let store = saved_store(&state, store);
        assert_eq!(store["overlay_groups"].as_array().map(Vec::len), Some(0));
        let state = restore_detached(stored(&store));
        assert_eq!(state.allocate_group(), Some((122, 17975)));
    }

    #[test]
    fn blocked_idless_group_keeps_its_assigned_port_on_restart() {
        let store = json!({"overlay_groups": [
            {"name": "Survey", "layers": [], "notes": "keep"},
            {"name": "Plans", "layers": []}
        ]});
        let state = OverlayState::new();
        restore_into(
            &state,
            stored(store.as_object().expect("settings")),
            |port| async move {
                if port == 17853 {
                    let source = std::io::Error::from(std::io::ErrorKind::AddrInUse);
                    return Err(crate::server_core::BindError { port, source });
                }
                Ok(tile_server::detached(port))
            },
        );
        let status = get_overlay_status(&state);
        assert_eq!(
            status.waiting[0].group.name, "Survey",
            "busy sources stay editable"
        );
        let dir = tempfile::tempdir().expect("temp dir");
        let db = turnout_settings::Store::open(dir.path().join("settings.json"));
        rename_group(&state, &db, 1, "Plans 2026".into());
        assert_eq!(db.snapshot()["overlay_groups"][0]["notes"], "keep");
        let restarted = restore_detached(load_saved(&turnout_settings::Store::open(db.path())));
        assert_eq!(group_ports(&restarted), [(0, 17853), (1, 18854)]);
        rename_group(&state, &db, 0, "Oslo survey".into());
        // Ask the OS for an ephemeral port instead of competing for a real group port.
        state.groups.lock().unpoison()[0].handle = tile_server::detached(0);
        block_on(async {
            assert!(retry_group(&state, 0));
            let status = get_overlay_status(&state);
            assert!(status.waiting.is_empty());
            assert_eq!(status.groups[0].name, "Oslo survey");
        });
    }

    struct FailingStore<'a> {
        state: &'a OverlayState,
        writes: Mutex<Vec<String>>,
    }

    impl SettingsStore for FailingStore<'_> {
        fn get(&self, _: &str) -> Option<serde_json::Value> {
            None
        }

        fn set(&self, key: &str, _: serde_json::Value) {
            self.writes.lock().unpoison().push(key.into());
        }

        fn set_pair(&self, entries: [(&str, serde_json::Value); 2]) {
            assert!(
                self.state.saving.try_lock().is_err(),
                "serialized publication"
            );
            let [(groups_key, groups), (floor_key, floor)] = entries;
            assert_eq!(groups_key, "overlay_groups");
            assert_eq!(groups[0]["id"], 0);
            assert_eq!(floor_key, NEXT_ID_KEY);
            assert_eq!(floor, 1);
            self.writes.lock().unpoison().push(groups_key.into());
        }

        fn save(&self) -> Result<(), String> {
            Err("disk full".into())
        }
    }

    #[test]
    fn overlay_groups_and_id_floor_publish_together() {
        let state = OverlayState::new();
        let store = FailingStore {
            state: &state,
            writes: Mutex::default(),
        };
        add_detached_group(&state);
        let status = rename_group(&state, &store, 0, "Survey".into());
        assert!(status.save_error.is_some());
        assert_eq!(store.writes.lock().unpoison().len(), 1);
    }

    #[test]
    fn a_failed_add_save_reports_the_error_and_retries_on_edit() {
        let state = OverlayState::new();
        let store = FailingStore {
            state: &state,
            writes: Mutex::default(),
        };
        add_detached_group(&state);
        let result = block_on(add_xyz_layer(
            &state,
            &store,
            "https://tiles.example.org/{z}/{x}/{y}.png".into(),
            "Survey".into(),
            Some(0),
            None,
        ));
        assert!(matches!(result, Err(CommandError::Io(reason)) if reason.contains("disk full")));
        let dir = tempfile::tempdir().expect("temp dir");
        let db = turnout_settings::Store::open(dir.path().join("settings.json"));
        assert!(get_overlay_status(&state).save_error.is_some());
        let status = rename_group(&state, &db, 0, "Plans".into());
        assert!(status.save_error.is_none());
        let restarted = restore_detached(load_saved(&turnout_settings::Store::open(db.path())));
        assert_eq!(
            get_overlay_status(&restarted).groups[0].layers[0].name,
            "Survey"
        );
    }

    #[test]
    fn a_group_whose_port_is_held_stays_saved_and_never_moves() {
        let store = fixture();
        let state = OverlayState::new();
        restore_into(&state, stored(&store), |port| async move {
            if port == 18854 {
                let source = std::io::Error::from(std::io::ErrorKind::AddrInUse);
                return Err(crate::server_core::BindError { port, source });
            }
            Ok(tile_server::detached(port))
        });
        assert_eq!(
            group_ports(&state),
            vec![(0, 17853), (2, 17855), (119, 18972), (5, 17858)],
            "group 1 isn't served anywhere else"
        );

        let saved = saved_store(&state, store.clone());
        assert_eq!(
            saved["overlay_groups"][1], store["overlay_groups"][1],
            "group 1 is saved back unchanged, in place"
        );
        assert_eq!(saved["overlay_groups"].as_array().map(Vec::len), Some(5));
        assert_eq!(
            state.allocate_group().map(|(id, _)| id),
            Some(120),
            "its id stays taken"
        );
    }

    #[test]
    fn a_held_group_port_fails_loudly() {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let port = holder.local_addr().expect("local addr").port();
        let error = block_on(tile_server::start(port))
            .err()
            .expect("a held port fails");
        assert_eq!(error.port, port);
        assert!(error.to_string().contains(&port.to_string()), "{error}");
        drop(holder);
    }

    fn maps_store(dir: &tempfile::TempDir) -> (OverlayState, turnout_settings::Store) {
        let db = turnout_settings::Store::open(dir.path().join("settings.json"));
        let data = json!({"overlay_groups": [
            {"id": 2, "name": "Survey", "layers": [
                {"kind": "geoJson", "name": "Stations", "path": dir.path().join("stations.geojson"), "visible":false, "opacity":0.5},
                {"kind": "xyz", "name": "Street map", "xyz_url": "https://tiles.example.org/{z}/{x}/{y}.png", "visible":true, "opacity":1.0}
            ]},
            {"id": 3, "name": "Plans", "layers": [
                {"kind": "xyz", "name": "Aerial", "xyz_url": "https://aerial.example.org/{z}/{x}/{y}.png", "visible":true, "opacity":1.0}
            ]}
        ]});
        (
            restore_detached(stored(data.as_object().expect("settings"))),
            db,
        )
    }

    #[test]
    fn showing_a_source_restores_its_layers_even_after_restart() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (state, db) = maps_store(&dir);
        let hidden = set_group_visible(&state, &db, 2, false);
        assert!(hidden.groups[0].layers.iter().all(|layer| !layer.visible));
        let reopened = restore_detached(load_saved(&db));
        let shown = set_group_visible(&reopened, &db, 2, true);
        assert!(!shown.groups[0].layers[0].visible);
        assert!(shown.groups[0].layers[1].visible);
        let again = set_group_visible(&reopened, &db, 2, true);
        assert!(!again.groups[0].layers[0].visible);
    }

    #[test]
    fn renaming_a_source_and_layer_preserves_the_link_and_siblings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (state, db) = maps_store(&dir);
        let before = get_overlay_status(&state);
        rename_group(&state, &db, 2, "Old Oslo".into());
        rename_layer(
            &state,
            &db,
            2,
            before.groups[0].layers[1].id,
            "Roads".into(),
        );
        let restored = get_overlay_status(&restore_detached(load_saved(&db)));
        assert_eq!(
            restored.groups[0].tilejson_url,
            before.groups[0].tilejson_url
        );
        assert_eq!(restored.groups[0].name, "Old Oslo");
        assert_eq!(restored.groups[0].layers[0].name, "Stations");
        assert_eq!(restored.groups[0].layers[1].name, "Roads");
    }

    #[test]
    fn removing_the_last_layer_keeps_the_source_and_its_port() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (state, db) = maps_store(&dir);
        let before = get_overlay_status(&state);
        let only = &before.groups[1].layers[0];
        let after = remove_overlay(&state, &db, 3, only.id);
        assert_eq!(after.groups.len(), 2);
        assert!(after.groups[1].layers.is_empty());
        let restarted = restore_detached(load_saved(&turnout_settings::Store::open(db.path())));
        assert_eq!(group_ports(&restarted), group_ports(&state));
        assert_eq!(
            get_overlay_status(&restarted).groups[1].tile_url,
            before.groups[1].tile_url
        );
    }

    #[test]
    fn a_transfer_preserves_health_and_uses_a_fresh_destination_id() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (state, db) = maps_store(&dir);
        let before = get_overlay_status(&state);
        let first = &before.groups[0].layers[0];
        assert_eq!(first.id, before.groups[1].layers[0].id);
        assert!(move_layer(&state, &db, first.id, 2, 99).is_err());
        let moved = move_layer(&state, &db, first.id, 2, 3).expect("move");
        assert_eq!(moved.groups[0].layers.len(), 1);
        let dest = &moved.groups[1].layers;
        assert_ne!(dest[0].id, dest[1].id);
        assert_eq!(dest[1].problem, first.problem);
        assert!(!dest[1].visible);
        assert_eq!(dest[1].opacity, 0.5);
        rename_layer(&state, &db, 3, dest[1].id, "Stops".into());
        let restored = get_overlay_status(&restore_detached(load_saved(&db)));
        assert_eq!(restored.groups[1].layers[0].name, "Aerial");
        assert_eq!(restored.groups[1].layers[1].name, "Stops");
    }

    #[test]
    fn locating_a_missing_file_keeps_the_layer_and_rejects_bad_replacements() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (state, db) = maps_store(&dir);
        let before = get_overlay_status(&state);
        let first = &before.groups[0].layers[0];
        assert!(matches!(first.problem, Some(LayerProblem::FileMissing(_))));
        let path = dir.path().join("oslo.geojson");
        let locate = || relink_file(&state, &db, 2, first.id, path.display().to_string());
        std::fs::write(&path, "{}").expect("empty geometry");
        assert!(locate().is_err());
        assert_eq!(
            get_overlay_status(&state).groups[0].layers[0].problem,
            first.problem
        );
        assert!(db.get("overlay_groups").is_none());
        std::fs::write(&path, r#"{"type":"Feature","geometry":{"type":"LineString","coordinates":[[10.6,59.8],[10.9,60.0]]}}"#).expect("map");
        let repaired = locate().expect("relink");
        assert_eq!(repaired.groups[0].layers[0].id, first.id);
        assert!(
            locate().is_err(),
            "a stale picker cannot overwrite a live map"
        );
        let restored = get_overlay_status(&restore_detached(load_saved(&db)));
        let group = &restored.groups[0];
        assert_eq!(group.tilejson_url, before.groups[0].tilejson_url);
        assert_eq!(group.layers.len(), 2);
        assert_eq!(group.layers[0].name, "Stations");
        assert_eq!(group.layers[0].problem, None);
        assert_eq!(group.layers[0].bbox, [10.6, 59.8, 10.9, 60.0]);
        assert!(!group.layers[0].visible);
        assert_eq!(group.layers[0].opacity, 0.5);
    }

    #[test]
    fn locate_checks_the_database_schema_and_file_type() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("district.mbtiles");
        let db = turnout_settings::Store::open(dir.path().join("settings.json"));
        let data = json!({"overlay_groups": [{"id": 2, "name": "Plans", "layers": [
            {"kind": "mbTiles", "name": "District", "path": path, "visible": true, "opacity": 1.0}
        ]}]});
        let state = restore_detached(stored(data.as_object().expect("settings")));
        let status = get_overlay_status(&state);
        let layer = &status.groups[0].layers[0];
        let locate = |file: &std::path::Path| {
            relink_file(&state, &db, 2, layer.id, file.display().to_string())
        };
        let wrong = dir.path().join("district.geojson");
        std::fs::write(
            &wrong,
            r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[10.6,59.8]}}"#,
        )
        .expect("map");
        assert!(locate(&wrong).is_err());
        let database = rusqlite::Connection::open(&path).expect("empty database");
        assert!(locate(&path).is_err());
        database.execute_batch("CREATE TABLE tiles (zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);").expect("tiles schema");
        let repaired = locate(&path).expect("relink");
        assert_eq!(repaired.groups[0].layers[0].problem, None);
        assert_eq!(repaired.groups[0].layers[0].kind, LayerKind::MbTiles);
    }

    #[test]
    fn status_counts_held_layers_and_unreadable_groups() {
        let store = json!({"overlay_groups": [
            {"id": 0, "name": "Survey", "layers": [{"kind": "pmTiles"}]},
            {"id": 1, "layers": []},
            {"id": 2, "name": "Plans", "layers": []}
        ]});
        let state = OverlayState::new();
        restore_into(
            &state,
            stored(store.as_object().expect("settings")),
            |port| async move {
                if port == 17855 {
                    let source = std::io::Error::from(std::io::ErrorKind::AddrInUse);
                    return Err(crate::server_core::BindError { port, source });
                }
                Ok(tile_server::detached(port))
            },
        );
        let status = json!(get_overlay_status(&state));
        assert_eq!(status["heldGroupCount"], 1);
        assert_eq!(status["groups"][0]["heldLayerCount"], 1);
    }

    #[test]
    fn apple_refresh_changes_the_preview_generation_without_exposing_credentials() {
        let state = restore_detached(stored(&fixture()));
        let before = json!(get_overlay_status(&state));
        let after = json!(apply_apple_credentials(
            &state,
            "fresh-credential",
            Some("12708"),
            None
        ));
        assert_ne!(
            before["groups"][3]["generation"],
            after["groups"][3]["generation"]
        );
        assert!(!after.to_string().contains("fresh-credential"));
    }

    #[test]
    fn a_group_with_only_unreadable_layers_keeps_them() {
        let store = json!({ "overlay_groups": [{"id": 4, "name": "Newer", "layers": [{"kind": "pmTiles", "name": "Rail"}]}] });
        let store = store.as_object().cloned().expect("object");
        let state = restore_detached(stored(&store));
        assert_eq!(group_ports(&state), vec![(4, 17857)]);
        assert_eq!(
            saved_store(&state, store.clone())["overlay_groups"],
            store["overlay_groups"]
        );
    }

    #[test]
    fn damaged_overlay_files_explain_what_to_replace() {
        let dir = tempfile::tempdir().expect("temporary directory");
        for (name, contents, reason) in [
            ("stations.geojson", r#"{"type":"Feature"#, "GeoJSON"),
            ("plans.kmz", "incomplete download", "KMZ"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, contents).expect("write broken file");
            let error = parse_overlay_file(path.to_str().expect("path"), kind_for_extension(name))
                .expect_err("reject damaged file")
                .to_string();
            assert!(error.contains(reason) && error.contains("again"), "{error}");
        }
    }
}
