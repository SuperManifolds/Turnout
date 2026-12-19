//! Overlay persistence: the on-disk schema (`SavedGroup`/`SavedLayer`/`SavedSource`),
//! reading `overlay_groups` entry by entry, rebuilding a group's layers on
//! restore, and turning the live groups back into the stored form. The live
//! tile-server state is the source of truth for what it serves; this maps it 1:1
//! to a serializable form (and back) and never stores short-lived secrets.
//!
//! A save never drops what the store held (invariant INV-P8). An entry this build
//! can't read (an unknown layer kind, a field of the wrong type) is kept verbatim
//! and written back where it was, and a layer whose source can't be restored (a
//! missing file, an `MBTiles` that won't open) stays as a problem layer.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use turnout_settings::keys;

use crate::server_core::UnpoisonExt;
use crate::store::SettingsStore;
use crate::tile_server::{self, LayerKind, LayerProblem, SourceDef};

use super::{MAX_GROUP_ID, OverlayState, parse_overlay_file, port_for_id};

const STORE_KEY: &str = keys::OVERLAY_GROUPS;
/// The group-id high-water mark: the id the next new group gets. Every id below
/// it was handed out before, so a deleted group's id, and with it its port, is
/// never given to another group.
const NEXT_ID_KEY: &str = keys::OVERLAY_NEXT_GROUP_ID;
/// Substring unique to Apple's satellite tile host, used to tell a satellite Apple
/// layer from a standard-map one when recovering `sat` from a legacy URL.
const APPLE_SAT_MARKER: &str = "sat-cdn";

/// A stored entry kept verbatim, with its index in the list it was read from so a
/// save writes it back in the same place.
#[derive(Clone)]
pub(super) struct HeldEntry {
    index: usize,
    raw: Value,
}

impl HeldEntry {
    pub(super) fn new(index: usize, raw: Value) -> Self {
        Self { index, raw }
    }
}

/// `live` with each held entry inserted back at its index, in index order. With
/// the live entries unchanged this rebuilds the stored list exactly.
fn interleave(live: Vec<Value>, held: &[HeldEntry]) -> Vec<Value> {
    let mut sorted: Vec<&HeldEntry> = held.iter().collect();
    sorted.sort_by_key(|h| h.index);
    sorted.into_iter().fold(live, |mut out, h| {
        out.insert(h.index.min(out.len()), h.raw.clone());
        out
    })
}

/// `overlay_groups` and the id high-water mark as read from the store.
pub(super) struct StoredOverlays {
    pub(super) groups: Vec<StoredGroup>,
    pub(super) next_id: Option<u32>,
}

/// One `overlay_groups` entry.
pub(super) enum StoredGroup {
    Readable(SavedGroup),
    /// Not a group this build can read; written back unchanged.
    Unreadable(Value),
}

impl StoredGroup {
    /// The id the entry claims, when it names one.
    fn saved_id(&self) -> Option<u32> {
        match self {
            StoredGroup::Readable(group) => group.id,
            StoredGroup::Unreadable(raw) => raw
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|id| u32::try_from(id).ok()),
        }
    }
}

pub(super) struct SavedGroup {
    // Persist the group id so its tile-server port (PREFERRED_PORT + id) is
    // stable across restarts. Optional for backward compatibility with stores
    // written before ids were saved (those restore in sequential order).
    pub(super) id: Option<u32>,
    pub(super) name: String,
    /// The layers this build can read, in stored order.
    layers: Vec<SavedLayer>,
    /// The layers it can't, each at its stored index.
    pub(super) held_layers: Vec<HeldEntry>,
    /// Raw fields to preserve alongside the assigned id when the port is blocked.
    pub(super) raw: Value,
}

/// The fields a group entry must have to be read.
#[derive(Deserialize)]
struct GroupFields {
    #[serde(default)]
    id: Option<u32>,
    name: String,
    layers: Vec<Value>,
}

/// A layer in its stored form: what a save writes and a restore rebuilds. Kept
/// by the app to put a removed layer back.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SavedLayer {
    name: String,
    visible: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hidden_by_group: bool,
    opacity: f32,
    #[serde(flatten)]
    source: SavedSource,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum SavedSource {
    Kmz { path: String },
    Shp { path: String },
    GeoJson { path: String },
    Wms {
        wms_url: String,
        wms_layer: String,
        /// The projection tiles are requested in. Stores from before it was saved
        /// requested Web Mercator.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wms_crs: Option<String>,
    },
    ArcGis { arcgis_url: String, arcgis_service: String },
    Xyz { xyz_url: String },
    Wmts { xyz_url: String },
    Apple {
        /// Satellite (vs standard map) imagery. The short-lived Apple access token
        /// is deliberately NOT persisted — the URL is rebuilt from the stored Apple
        /// credentials on restore, so the store never holds a stale/secret token.
        #[serde(default)]
        sat: bool,
        /// Back-compat: older stores persisted the full tokenized URL. Read to
        /// recover `sat` and used as a fallback; never written by current saves.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        xyz_url: Option<String>,
    },
    Bing { xyz_url: String },
    MbTiles { path: String },
}

/// Reads the stored `overlay_groups` and id high-water mark. Each group, and each
/// layer inside a group, is read on its own, so one bad entry never hides the
/// others.
pub(super) fn parse_store(groups: Option<Value>, next_id: Option<&Value>) -> StoredOverlays {
    let entries = match groups {
        Some(Value::Array(entries)) => entries,
        None | Some(Value::Null) => Vec::new(),
        Some(other) => {
            tracing::warn!("{STORE_KEY} is not a list ({other}); starting with no groups");
            Vec::new()
        }
    };
    StoredOverlays {
        groups: entries.into_iter().map(parse_group).collect(),
        next_id: next_id
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok()),
    }
}

fn parse_group(raw: Value) -> StoredGroup {
    let fields = match GroupFields::deserialize(&raw) {
        Ok(fields) => fields,
        Err(e) => {
            tracing::warn!("keeping an overlay group this version can't read as it is: {e}");
            return StoredGroup::Unreadable(raw);
        }
    };
    let mut layers = Vec::new();
    let mut held_layers = Vec::new();
    for (index, layer) in fields.layers.into_iter().enumerate() {
        match SavedLayer::deserialize(&layer) {
            Ok(saved) => layers.push(saved),
            Err(e) => {
                tracing::warn!(
                    "keeping a layer of group '{}' this version can't read as it is: {e}",
                    fields.name
                );
                held_layers.push(HeldEntry::new(index, layer));
            }
        }
    }
    StoredGroup::Readable(SavedGroup {
        id: fields.id,
        name: fields.name,
        layers,
        held_layers,
        raw,
    })
}

/// The ids a restore gives the stored groups, in order (`None` for an entry it
/// won't serve), and the high-water mark after it.
///
/// A readable group keeps its saved id while that is free, so its port stays
/// stable. A missing id (a store from before ids were saved) or a duplicate one
/// takes the lowest free id at or above the stored mark, so it never reuses a
/// deleted group's id; a store without a mark predates it and starts from 0. The
/// id an unreadable entry claims stays reserved for it.
pub(super) fn plan_group_ids(stored: &StoredOverlays) -> (Vec<Option<u32>>, u32) {
    let claimed: HashSet<u32> = stored
        .groups
        .iter()
        .filter(|g| matches!(g, StoredGroup::Readable(_)))
        .filter_map(StoredGroup::saved_id)
        .collect();
    let reserved: HashSet<u32> = stored
        .groups
        .iter()
        .filter(|g| matches!(g, StoredGroup::Unreadable(_)))
        .filter_map(StoredGroup::saved_id)
        .filter(|id| !claimed.contains(id))
        .collect();
    let readable_ids: Vec<Option<u32>> = stored
        .groups
        .iter()
        .filter_map(|g| match g {
            StoredGroup::Readable(group) => Some(group.id),
            StoredGroup::Unreadable(_) => None,
        })
        .collect();
    let floor = stored.next_id.unwrap_or(0);
    let mut assigned = allocate_group_ids(&readable_ids, &reserved, floor).into_iter();
    let ids: Vec<Option<u32>> = stored
        .groups
        .iter()
        .map(|g| match g {
            StoredGroup::Readable(_) => assigned.next().flatten(),
            StoredGroup::Unreadable(_) => None,
        })
        .collect();
    let next = ids
        .iter()
        .flatten()
        .chain(&reserved)
        .map(|id| id.saturating_add(1))
        .fold(floor, u32::max);
    (ids, next)
}

/// Assigns a concrete id to each readable group. A saved id is reused when it is
/// still free; a missing id or a collision takes the lowest free id at or above
/// `floor` that has a port, or `None` when no such id is left.
fn allocate_group_ids(
    saved_ids: &[Option<u32>],
    reserved: &HashSet<u32>,
    floor: u32,
) -> Vec<Option<u32>> {
    let mut used: HashSet<u32> = reserved.clone();
    saved_ids
        .iter()
        .map(|&preferred| {
            let id = match preferred {
                Some(id) if !used.contains(&id) && port_for_id(id).is_some() => Some(id),
                _ => (floor..=MAX_GROUP_ID)
                    .find(|id| !used.contains(id) && port_for_id(*id).is_some()),
            };
            used.extend(id);
            id
        })
        .collect()
}

/// The layer kind for a restored XYZ-family source. The kind must round-trip so
/// that kind-specific behaviour (notably Apple token refresh) still applies to
/// restored layers.
fn kind_for_saved_source(source: &SavedSource) -> LayerKind {
    match source {
        SavedSource::Wmts { .. } => LayerKind::Wmts,
        SavedSource::Apple { .. } => LayerKind::Apple,
        SavedSource::Bing { .. } => LayerKind::Bing,
        _ => LayerKind::Xyz,
    }
}

/// The stored Apple credentials used to rebuild restored Apple layer URLs, since
/// the short-lived token is intentionally not persisted with the layer.
pub struct AppleCreds {
    pub access_key: Option<String>,
    pub map_version: Option<String>,
    pub sat_version: Option<String>,
}

impl AppleCreds {
    /// A tile URL for the given imagery, or `None` when the key or the relevant
    /// version is missing.
    fn url(&self, sat: bool) -> Option<String> {
        let key = self.access_key.as_deref()?;
        let ver = if sat { self.sat_version.as_deref() } else { self.map_version.as_deref() }?;
        Some(turnout_core::geo::apple_tile_url(key, ver, sat))
    }
}

/// Rebuilds a group's readable layers on `handle`, in stored order.
pub(super) fn restore_layers(
    handle: &tile_server::ServerHandle,
    group: &SavedGroup,
    apple: &AppleCreds,
) {
    for layer in &group.layers {
        restore_layer(handle, layer, apple);
    }
}

pub(super) fn restore_layer(
    handle: &tile_server::ServerHandle,
    layer: &SavedLayer,
    apple: &AppleCreds,
) {
    // Capture the id the add actually assigned so the follow-up name/visibility/
    // opacity apply to THIS layer. A `.last()` guess would silently target the
    // previous layer whenever an add no-ops (e.g. a file whose geometry vanished
    // between sessions), corrupting the sibling.
    let id = match &layer.source {
        SavedSource::Kmz { path } | SavedSource::Shp { path } | SavedSource::GeoJson { path } => {
            let kind = match &layer.source {
                SavedSource::Shp { .. } => LayerKind::Shp,
                SavedSource::GeoJson { .. } => LayerKind::GeoJson,
                _ => LayerKind::Kmz,
            };
            restore_file_layer(handle, layer, path, kind)
        }
        SavedSource::Wms { wms_url, wms_layer, wms_crs } => {
            let crs = wms_crs.clone().unwrap_or_else(|| crate::wms::DEFAULT_CRS.to_owned());
            handle.add_wms_layer(wms_url.clone(), wms_layer.clone(), crs, layer.name.clone())
        }
        SavedSource::ArcGis { arcgis_url, arcgis_service } => {
            handle.add_arcgis_layer(arcgis_url.clone(), arcgis_service.clone(), layer.name.clone())
        }
        SavedSource::Apple { sat, xyz_url } => {
            let is_sat = *sat || xyz_url.as_deref().is_some_and(|u| u.contains(APPLE_SAT_MARKER));
            // Rebuild the URL from the stored credentials (the freshest known key);
            // the token refresher rewrites it again once it fetches a live token.
            // Fall back to a legacy saved URL, then to a token-less marker URL that
            // is still correctly classified — so the layer is kept (and filled in by
            // the next refresh) rather than dropped when credentials are absent.
            let url = apple
                .url(is_sat)
                .or_else(|| xyz_url.clone())
                .unwrap_or_else(|| turnout_core::geo::apple_tile_url("", "", is_sat));
            handle.add_xyz_layer_with_kind(url, layer.name.clone(), LayerKind::Apple)
        }
        SavedSource::Xyz { xyz_url } | SavedSource::Wmts { xyz_url } | SavedSource::Bing { xyz_url } => {
            // Preserve the specific kind so kind-specific behaviour still applies.
            handle.add_xyz_layer_with_kind(xyz_url.clone(), layer.name.clone(), kind_for_saved_source(&layer.source))
        }
        SavedSource::MbTiles { path } => {
            match handle.add_mbtiles_layer(path.clone(), layer.name.clone()) {
                Ok(id) => id,
                Err(e) => {
                    tracing::warn!(
                        "restore: failed to open MBTiles {path}: {e}; keeping it as a problem layer"
                    );
                    let source = SourceDef::MbTiles {
                        path: path.clone(),
                        max_zoom: tile_server::MAX_ZOOM,
                    };
                    let problem = LayerProblem::for_file(path, e.to_string());
                    handle.add_unavailable_layer(source, layer.name.clone(), problem)
                }
            }
        }
    };

    handle.rename_layer(id, layer.name.clone());
    handle.restore_visibility(id, layer.visible, layer.hidden_by_group);
    handle.set_layer_opacity(id, layer.opacity);
}

/// Restores a KMZ/Shp/GeoJson layer, or keeps it as a problem layer when its file
/// is missing, unreadable or has nothing to draw (an unmounted drive, say).
fn restore_file_layer(
    handle: &tile_server::ServerHandle,
    layer: &SavedLayer,
    path: &str,
    kind: LayerKind,
) -> u32 {
    let added = match parse_overlay_file(path, kind) {
        Ok(data) => handle
            .add_kmz_layer(data, Some(path.to_owned()), kind)
            .ok_or_else(|| "no geometry to display".to_owned()),
        Err(e) => Err(e.to_string()),
    };
    added.unwrap_or_else(|reason| {
        tracing::warn!("restore: {path}: {reason}; keeping it as a problem layer");
        handle.add_unavailable_layer(
            SourceDef::file(kind, Some(path.to_owned())),
            layer.name.clone(),
            LayerProblem::for_file(path, reason),
        )
    })
}

/// The persisted form of a live layer. File layers without a path can't be
/// re-parsed on restore, so they have none.
pub(super) fn saved_layer(layer: &tile_server::Layer) -> Option<SavedLayer> {
    let source = match &layer.source {
        SourceDef::Kmz { path: Some(p) } => SavedSource::Kmz { path: p.clone() },
        SourceDef::Shp { path: Some(p) } => SavedSource::Shp { path: p.clone() },
        SourceDef::GeoJson { path: Some(p) } => SavedSource::GeoJson { path: p.clone() },
        SourceDef::Kmz { path: None }
        | SourceDef::Shp { path: None }
        | SourceDef::GeoJson { path: None } => return None,
        SourceDef::Wms {
            base_url,
            layer_name,
            crs,
        } => SavedSource::Wms {
            wms_url: base_url.clone(),
            wms_layer: layer_name.clone(),
            wms_crs: Some(crs.clone()),
        },
        SourceDef::ArcGis {
            base_url,
            service_name,
        } => SavedSource::ArcGis {
            arcgis_url: base_url.clone(),
            arcgis_service: service_name.clone(),
        },
        SourceDef::Xyz { url_template } => SavedSource::Xyz {
            xyz_url: url_template.clone(),
        },
        SourceDef::Wmts { url_template } => SavedSource::Wmts {
            xyz_url: url_template.clone(),
        },
        SourceDef::Bing { url_template } => SavedSource::Bing {
            xyz_url: url_template.clone(),
        },
        // Persist only which imagery it is, never the tokenized URL.
        SourceDef::Apple { sat } => SavedSource::Apple {
            sat: *sat,
            xyz_url: None,
        },
        SourceDef::MbTiles { path, .. } => SavedSource::MbTiles { path: path.clone() },
    };
    Some(SavedLayer {
        name: layer.name.clone(),
        visible: layer.visible,
        hidden_by_group: layer.hidden_by_group,
        opacity: layer.opacity,
        source,
    })
}

pub(super) fn layer_values(handle: &tile_server::ServerHandle) -> Vec<Value> {
    handle
        .state
        .layers
        .read()
        .unpoison()
        .iter()
        .filter_map(saved_layer)
        .map(|layer| serde_json::json!(layer))
        .collect()
}

/// `overlay_groups` as it is saved: every live group with its held layers back in
/// place, and the held groups back in theirs; plus the id high-water mark.
pub(super) fn snapshot(state: &OverlayState) -> (Vec<Value>, u32) {
    let groups = state.groups.lock().unpoison();
    let live: Vec<Value> = groups
        .iter()
        .map(|g| {
            let saved = layer_values(&g.handle);
            let mut entry = g.waiting.as_ref().map_or(Value::Null, |w| w.raw.clone());
            entry["id"] = g.id.into();
            entry["name"] = g.name.clone().into();
            if g.waiting
                .as_ref()
                .is_none_or(|w| w.restored_layers != saved)
            {
                entry["layers"] = Value::Array(interleave(saved, &g.held_layers));
            }
            entry
        })
        .collect();
    drop(groups);
    let held = state.held_groups.lock().unpoison();
    let next = *state.next_group_id.lock().unpoison();
    (interleave(live, &held), next)
}

/// Serialize snapshot through publication, without holding the live groups
/// lock over disk I/O. Every edit retries the entire current snapshot.
pub(super) fn save_groups(state: &OverlayState, store: &dyn SettingsStore) -> super::OverlayStatus {
    let _saving = state.saving.lock().unpoison();
    let (groups, next_id) = snapshot(state);
    store.set_pair([
        (STORE_KEY, Value::Array(groups)),
        (NEXT_ID_KEY, Value::from(next_id)),
    ]);
    let error = store.save().err().map(|reason| {
        tracing::error!("failed to persist overlays: {reason}");
        format!("Map changes are active but not saved: {reason}. Edit a source to retry.")
    });
    *state.save_error.lock().unpoison() = error;
    super::get_overlay_status(state)
}

pub(super) fn load_saved(store: &dyn SettingsStore) -> StoredOverlays {
    parse_store(store.get(STORE_KEY), store.get(NEXT_ID_KEY).as_ref())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    /// A v0.8.0 store with every layer kind, one kind this build doesn't know,
    /// a legacy Apple layer, a WMS layer saved before projections, and keys
    /// v0.8.0 doesn't know. Its file layers point at files that don't exist.
    pub(crate) const FIXTURE: &str = include_str!("../../tests/fixtures/settings-v0.8.0.json");

    pub(crate) fn fixture() -> serde_json::Map<String, Value> {
        serde_json::from_str(FIXTURE).expect("the fixture is a JSON object")
    }

    pub(crate) fn stored(store: &serde_json::Map<String, Value>) -> StoredOverlays {
        parse_store(store.get(STORE_KEY).cloned(), store.get(NEXT_ID_KEY))
    }

    fn no_apple() -> AppleCreds {
        AppleCreds {
            access_key: None,
            map_version: None,
            sat_version: None,
        }
    }

    pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(future)
    }

    /// Restores `stored` into `state` through the real restore, with each
    /// group's server started by `start` instead of on its fixed port.
    pub(crate) fn restore_into<F, Fut>(state: &OverlayState, stored: StoredOverlays, start: F)
    where
        F: Fn(u16) -> Fut,
        Fut: std::future::Future<
                Output = Result<tile_server::ServerHandle, crate::server_core::BindError>,
            >,
    {
        block_on(super::super::restore_groups(
            state,
            stored,
            &no_apple(),
            start,
        ));
    }

    /// Restores `stored` into a fresh state, serving every group on a handle
    /// that binds no port.
    pub(crate) fn restore_detached(stored: StoredOverlays) -> OverlayState {
        let state = OverlayState::new();
        restore_into(&state, stored, |port| async move {
            Ok(tile_server::detached(port))
        });
        state
    }

    /// `store` after a save of `state`: the save sets only the overlay keys.
    pub(crate) fn saved_store(
        state: &OverlayState,
        mut store: serde_json::Map<String, Value>,
    ) -> serde_json::Map<String, Value> {
        let (groups, next) = snapshot(state);
        store.insert(STORE_KEY.to_owned(), Value::Array(groups));
        store.insert(NEXT_ID_KEY.to_owned(), json!(next));
        store
    }

    fn layer(group: &Value, name: &str) -> Value {
        group["layers"]
            .as_array()
            .and_then(|layers| layers.iter().find(|l| l["name"] == name))
            .cloned()
            .unwrap_or_else(|| panic!("no layer {name}"))
    }

    /// Each layer's problem, in layer order.
    fn problems(handle: &tile_server::ServerHandle) -> Vec<Option<LayerProblem>> {
        let layers = handle.state.layers.read().unpoison();
        layers
            .iter()
            .map(|l| handle.layer_health(l.id).problem)
            .collect()
    }

    fn ids(saved: &[Option<u32>]) -> Vec<Option<u32>> {
        allocate_group_ids(saved, &HashSet::new(), 0)
    }

    #[test]
    fn contiguous_ids_are_preserved() {
        assert_eq!(
            ids(&[Some(0), Some(1), Some(2)]),
            vec![Some(0), Some(1), Some(2)]
        );
    }

    #[test]
    fn gap_after_removal_keeps_ids_and_ports() {
        // Group 1 was removed in a prior session; the survivor must keep id 2
        // (and therefore its port), not slide down to 1.
        assert_eq!(ids(&[Some(0), Some(2)]), vec![Some(0), Some(2)]);
    }

    #[test]
    fn reorder_keeps_each_groups_id() {
        assert_eq!(
            ids(&[Some(2), Some(0), Some(1)]),
            vec![Some(2), Some(0), Some(1)]
        );
    }

    #[test]
    fn legacy_store_without_ids_falls_back_to_sequential() {
        assert_eq!(ids(&[None, None, None]), vec![Some(0), Some(1), Some(2)]);
    }

    #[test]
    fn duplicate_saved_ids_are_disambiguated() {
        assert_eq!(ids(&[Some(1), Some(1)]), vec![Some(1), Some(0)]);
    }

    #[test]
    fn mixed_legacy_and_saved_ids_avoid_collision() {
        assert_eq!(ids(&[Some(2), None, None]), vec![Some(2), Some(0), Some(1)]);
    }

    #[test]
    fn fallback_ids_start_at_the_mark_and_skip_reserved_ones() {
        let reserved = HashSet::from([7]);
        assert_eq!(
            allocate_group_ids(&[Some(1), Some(1), None], &reserved, 6),
            vec![Some(1), Some(6), Some(8)]
        );
    }

    #[test]
    fn source_visibility_is_compatible_in_both_directions() {
        // v0.8.0 flattens the same tagged source into these three fields.
        #[derive(Deserialize, Serialize)]
        struct LegacyLayer {
            name: String,
            visible: bool,
            opacity: f32,
            #[serde(flatten)]
            source: SavedSource,
        }
        let store = fixture();
        let state = restore_detached(stored(&store));
        let groups = state.groups.lock().unpoison();
        groups[0].handle.set_all_visible(false);
        drop(groups);
        let saved = saved_store(&state, store);
        let layer = &saved[STORE_KEY][0]["layers"][0];
        assert_eq!(layer["hiddenByGroup"], true);
        let legacy: LegacyLayer = serde_json::from_value(layer.clone()).expect("legacy reader");
        assert!(!legacy.visible);
        let reread: SavedLayer =
            serde_json::from_value(serde_json::to_value(legacy).expect("serialize legacy layer"))
                .expect("legacy save");
        assert!(
            serde_json::to_value(reread)
                .expect("serialize layer")
                .get("hiddenByGroup")
                .is_none()
        );
    }

    #[test]
    fn fixture_reads_every_group_and_holds_only_the_unknown_layer() {
        let stored = stored(&fixture());
        assert_eq!(stored.groups.len(), 5);
        assert_eq!(stored.next_id, None, "v0.8.0 has no high-water mark");
        let readable: Vec<&SavedGroup> = stored
            .groups
            .iter()
            .map(|g| match g {
                StoredGroup::Readable(group) => group,
                StoredGroup::Unreadable(raw) => panic!("group not read: {raw}"),
            })
            .collect();
        let layer_counts: Vec<usize> = readable.iter().map(|g| g.layers.len()).collect();
        assert_eq!(layer_counts, vec![3, 3, 2, 4, 2]);
        let held: Vec<(usize, &Value)> = readable
            .iter()
            .flat_map(|g| g.held_layers.iter().map(|h| (h.index, &h.raw)))
            .collect();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].0, 1);
        assert_eq!(held[0].1["kind"], "pmTiles");
    }

    #[test]
    fn fixture_round_trips_with_nothing_lost() {
        let store = fixture();
        let state = restore_detached(stored(&store));
        let saved = saved_store(&state, store.clone());

        // Every key the save doesn't own is untouched, unknown ones included.
        for (key, value) in &store {
            if key != STORE_KEY {
                assert_eq!(saved.get(key), Some(value), "{key}");
            }
        }
        assert_eq!(saved[NEXT_ID_KEY], json!(120), "above the highest id, 119");

        // The groups come back exactly, save for two existing migrations: a
        // legacy Apple layer's tokenized URL becomes its `sat` flag (tokens are
        // never saved), and a WMS layer saved before projections gets the one it
        // was always requested in.
        let mut expected = store[STORE_KEY].clone();
        let apple = &mut expected[3]["layers"][1];
        apple.as_object_mut().expect("layer").remove("xyz_url");
        apple["sat"] = json!(true);
        expected[1]["layers"][1]["wms_crs"] = json!(crate::wms::DEFAULT_CRS);
        assert_eq!(saved[STORE_KEY], expected);
    }

    #[test]
    fn a_layer_that_failed_to_restore_survives_the_next_save() {
        let store = fixture();
        let state = restore_detached(stored(&store));
        let groups = state.groups.lock().unpoison();
        let missing = |path: &str| Some(LayerProblem::FileMissing(path.into()));
        assert_eq!(
            problems(&groups[0].handle),
            vec![
                missing("/Users/ingrid/Documents/NIMBY/bybanen-2030.kmz"),
                missing("/Users/ingrid/Documents/NIMBY/kommuner/kommuner.shp"),
                missing("/Users/ingrid/Documents/NIMBY/stations.geojson"),
            ],
            "the missing KMZ, Shapefile and GeoJSON stay as problems"
        );
        assert_eq!(
            problems(&groups[3].handle),
            vec![
                None,
                None,
                None,
                missing("/Volumes/Archive/tiles/bergen-2019.mbtiles"),
            ],
            "the MBTiles on an unmounted drive is kept"
        );
        drop(groups);

        // The user edits something else: the next save still writes them back.
        let (saved, _) = snapshot(&state);
        for name in ["Bergen tram 2030", "Kommunegrenser", "Stations"] {
            assert_eq!(layer(&saved[0], name), layer(&store[STORE_KEY][0], name));
        }
        assert_eq!(
            layer(&saved[3], "Bergen 2019"),
            layer(&store[STORE_KEY][3], "Bergen 2019")
        );
    }

    #[test]
    fn an_unreadable_group_is_written_back_unchanged_and_the_rest_load() {
        let mut store = fixture();
        let broken =
            json!({"id": 9, "name": "Broken", "layers": "not a list", "colour": "#d9534f"});
        let groups = store[STORE_KEY].as_array_mut().expect("groups");
        groups.insert(2, broken.clone());
        groups.push(json!("not a group"));
        let expected = store[STORE_KEY].clone();

        let stored = stored(&store);
        let (ids, next) = plan_group_ids(&stored);
        assert_eq!(
            ids,
            vec![Some(0), Some(1), None, Some(2), Some(119), Some(5), None]
        );
        assert_eq!(next, 120);
        let state = restore_detached(stored);
        assert_eq!(
            state.groups.lock().unpoison().len(),
            5,
            "the other groups load"
        );

        let (saved, _) = snapshot(&state);
        assert_eq!(saved[2], broken);
        assert_eq!(saved[6], json!("not a group"));
        assert_eq!(saved.len(), expected.as_array().map_or(0, Vec::len));
    }

    #[test]
    fn an_unreadable_groups_id_stays_reserved() {
        let store = json!({ STORE_KEY: [{"id": 3, "name": 42, "layers": []}, {"name": "Legacy", "layers": []}] });
        let (ids, next) = plan_group_ids(&stored(store.as_object().expect("object")));
        assert_eq!(ids, vec![None, Some(0)]);
        assert_eq!(next, 4, "id 3 belongs to the unreadable group");
    }

    #[test]
    fn a_layer_moved_away_leaves_the_held_ones_in_place() {
        let held = [HeldEntry::new(1, json!("b")), HeldEntry::new(3, json!("d"))];
        assert_eq!(
            interleave(vec![json!("a"), json!("c")], &held),
            vec![json!("a"), json!("b"), json!("c"), json!("d")]
        );
        assert_eq!(
            interleave(vec![json!("a")], &held),
            vec![json!("a"), json!("b"), json!("d")]
        );
        assert_eq!(interleave(Vec::new(), &held), vec![json!("b"), json!("d")]);
    }

    #[test]
    fn saved_layer_json_round_trips_stably() {
        // Locks the on-disk layer schema: a mix of source kinds must serialize
        // and deserialize back to the identical JSON. A field rename or a variant
        // change that broke this would silently drop users' overlays.
        let layers = vec![
            SavedLayer {
                name: "kmz".into(),
                visible: true,
                hidden_by_group: false,
                opacity: 1.0,
                source: SavedSource::Kmz {
                    path: "/a/b.kmz".into(),
                },
            },
            SavedLayer {
                name: "wms".into(),
                visible: false,
                hidden_by_group: false,
                opacity: 0.5,
                source: SavedSource::Wms {
                    wms_url: "http://w".into(),
                    wms_layer: "L".into(),
                    wms_crs: None,
                },
            },
            SavedLayer {
                name: "sat".into(),
                visible: true,
                hidden_by_group: false,
                opacity: 0.8,
                source: SavedSource::Apple {
                    sat: true,
                    xyz_url: None,
                },
            },
            SavedLayer {
                name: "mb".into(),
                visible: true,
                hidden_by_group: false,
                opacity: 1.0,
                source: SavedSource::MbTiles {
                    path: "/t.mbtiles".into(),
                },
            },
        ];
        let json = serde_json::to_string(&layers).expect("serialize");
        let back: Vec<SavedLayer> = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(serde_json::to_string(&back).expect("re-serialize"), json);
    }

    #[test]
    fn a_wms_layer_saved_before_projections_loads_and_one_after_keeps_its_own() {
        let old: SavedSource = serde_json::from_str(r#"{"kind":"wms","wms_url":"http://w","wms_layer":"L"}"#)
            .expect("an older store still loads");
        assert!(matches!(old, SavedSource::Wms { wms_crs: None, .. }));

        let new = SavedSource::Wms { wms_url: "http://w".into(), wms_layer: "L".into(), wms_crs: Some("EPSG:3301".into()) };
        let json = serde_json::to_string(&new).expect("serialize");
        assert!(json.contains(r#""wms_crs":"EPSG:3301""#), "{json}");
    }

    #[test]
    fn restored_xyz_family_keeps_its_kind() {
        let url = || "https://example.test/{z}/{x}/{y}".to_string();
        assert_eq!(kind_for_saved_source(&SavedSource::Apple { sat: false, xyz_url: None }), LayerKind::Apple);
        assert_eq!(kind_for_saved_source(&SavedSource::Bing { xyz_url: url() }), LayerKind::Bing);
        assert_eq!(kind_for_saved_source(&SavedSource::Wmts { xyz_url: url() }), LayerKind::Wmts);
        assert_eq!(kind_for_saved_source(&SavedSource::Xyz { xyz_url: url() }), LayerKind::Xyz);
    }

    #[test]
    fn legacy_apple_store_deserializes_with_url_and_sat_default() {
        // Old stores persisted the full tokenized URL under `xyz_url` (enum
        // rename_all renames variants, not their fields); it must still load
        // (sat defaults false, url retained for fallback / sat recovery).
        let legacy = r#"{"kind":"apple","xyz_url":"https://sat-cdn.apple-mapkit.com/tile?accessKey=abc"}"#;
        let src: SavedSource = serde_json::from_str(legacy).expect("legacy apple loads");
        match src {
            SavedSource::Apple { sat, xyz_url } => {
                assert!(!sat);
                assert!(xyz_url.as_deref().is_some_and(|u| u.contains(APPLE_SAT_MARKER)));
            }
            _ => panic!("expected Apple"),
        }
    }

    #[test]
    fn apple_creds_build_url_only_with_key_and_version() {
        let creds = AppleCreds {
            access_key: Some("k".into()),
            map_version: Some("9".into()),
            sat_version: None,
        };
        assert!(creds.url(false).is_some_and(|u| u.contains("access")));
        assert!(creds.url(true).is_none(), "no sat version -> no sat url");
        let none = AppleCreds { access_key: None, map_version: Some("9".into()), sat_version: None };
        assert!(none.url(false).is_none(), "no key -> no url");
    }
}
