use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use crate::error::CommandResult;
use crate::server_core::{self, UnpoisonExt};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use futures::StreamExt;
use lru::LruCache;
use tiny_skia::Pixmap;
use tokio::sync::watch;
use tower_http::cors::CorsLayer;
use turnout_core::kml::OverlayData;

mod activity;
mod cache;
mod fetch;
mod file;
mod health;
mod render;
#[cfg(test)]
mod tests;

pub use activity::NimbyActivity;
pub(crate) use file::FileLayer;
pub use health::{LAYER_HEALTH_TARGET, LayerHealth, LayerProblem};

use activity::ServedClock;
use cache::{RemoteCache, layer_key};

use fetch::{
    RemoteReq, fetch_arcgis_tile, fetch_wms_tile, fetch_xyz_tile, get_remote_cached, mbtiles_conn,
    put_remote_cached, read_mbtiles_tile,
};
use render::Composite;

const TILE_SIZE: u32 = 256;
/// A screenful of composited PNGs per group. Linux leaves more of the
/// process budget for Vulkan and glibc arenas. Reserve more cache for ORM:
/// a miss there costs a vector render, while an imagery tile can be refetched.
const RENDER_CACHE_BYTES: usize = if cfg!(target_os = "linux") { 2 } else { 4 } * 1024 * 1024;
/// Encoded tiles shared by all groups, about 400 imagery tiles on Linux
/// and 2000 elsewhere.
const REMOTE_CACHE_BYTES: usize = if cfg!(target_os = "linux") { 8 } else { 40 } * 1024 * 1024;
/// Every group shares these slots, held from upstream fetch through PNG encoding.
const RENDER_SLOTS: usize = 4;
/// Ordered lookahead per composite. At most 8 upstream bodies (16 MiB total)
/// are being read across all groups, independent of the number of layers.
const LAYER_FETCHES: usize = 2;
/// Max cached open `MBTiles` read connections; bounds file descriptors when many
/// distinct `MBTiles` layers are added. Evicting closes the connection once unused.
const MBTILES_CONN_CACHE: usize = 16;
pub const PREFERRED_PORT: u16 = 17853;
pub(crate) const MAX_ZOOM: u8 = 22;
const HTTP_TIMEOUT_SECS: u64 = 8;
const TILE_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Substring unique to Apple's satellite tile host, used to tell a satellite Apple
/// layer from a standard-map one when a layer is added.
pub const APPLE_SAT_MARKER: &str = "sat-cdn";
/// Request header the app's own map sends with [`PREVIEW_HEADER_VALUE`], so its
/// requests aren't counted as NIMBY Rails loading tiles.
pub const PREVIEW_HEADER: &str = "x-turnout-preview";
pub const PREVIEW_HEADER_VALUE: &str = "1";

const WEB_MERCATOR_EXTENT: (f64, f64, f64, f64) = (-180.0, -85.051_129, 180.0, 85.051_129);

/// The remote tile cache every group server shares.
static REMOTE_CACHE: LazyLock<Arc<Mutex<RemoteCache>>> =
    LazyLock::new(|| Arc::new(Mutex::new(RemoteCache::new(REMOTE_CACHE_BYTES))));

/// The next group server's key in [`REMOTE_CACHE`]. Never reused, so a new
/// server can't be served a removed one's tiles.
static NEXT_SERVER_KEY: AtomicU32 = AtomicU32::new(0);

/// The [`RENDER_SLOTS`] shared by every group server.
static RENDER_PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(RENDER_SLOTS);

/// What a group server calls when an upstream rejects a layer's credentials
/// (Apple's 403 on an expired access key), so a fresh key can be fetched.
type AuthRejectedHook = Arc<dyn Fn() + Send + Sync>;

/// The process-wide [`AuthRejectedHook`]; the first one installed wins.
static AUTH_REJECTED: std::sync::OnceLock<AuthRejectedHook> = std::sync::OnceLock::new();

/// Installs the hook every group server calls when an upstream rejects a
/// layer's credentials. Only the first call has an effect.
pub fn on_auth_rejected(hook: AuthRejectedHook) {
    let _ = AUTH_REJECTED.set(hook);
}

/// Runs the [`on_auth_rejected`] hook, a no-op before one is installed.
fn auth_rejected() {
    if let Some(hook) = AUTH_REJECTED.get() {
        hook();
    }
}


pub struct DecodedImage {
    pixmap: Pixmap,
    north: f64,
    south: f64,
    east: f64,
    west: f64,
    rotation: f64,
    /// `(west, south, east, north)` of the image as drawn, rotation included.
    footprint: (f64, f64, f64, f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerKind {
    Kmz, Shp, GeoJson, Wms, ArcGis, Xyz, Wmts, Apple, Bing, MbTiles,
}

/// A layer's data source: the single, self-describing, serializable definition of
/// where a layer's tiles come from. This is both the live description and the
/// persisted form — there is no parallel "saved" type. Runtime-only data (parsed
/// file geometry + rasterized ground overlays for file layers, and Apple's live
/// tokenized URL) is NOT here; it lives in [`TileState::runtime`], keyed by layer
/// id, so the definition stays serializable and free of secrets.
#[derive(Clone)]
pub enum SourceDef {
    Kmz { path: Option<String> },
    Shp { path: Option<String> },
    GeoJson { path: Option<String> },
    /// `crs` is the projection tiles are requested in (see `wms::WmsLayerInfo`).
    Wms { base_url: String, layer_name: String, crs: String },
    ArcGis { base_url: String, service_name: String },
    Xyz { url_template: String },
    Wmts { url_template: String },
    /// Apple imagery. Only whether it is satellite is persisted (via `SavedSource`);
    /// the tokenized URL is runtime state in [`TileState::runtime`].
    Apple { sat: bool },
    Bing { url_template: String },
    MbTiles { path: String, max_zoom: u8 },
}

impl SourceDef {
    /// The definition of a file layer of `kind` (`Shp`, `GeoJson`, else KMZ).
    #[must_use]
    pub fn file(kind: LayerKind, path: Option<String>) -> Self {
        match kind {
            LayerKind::Shp => SourceDef::Shp { path },
            LayerKind::GeoJson => SourceDef::GeoJson { path },
            _ => SourceDef::Kmz { path },
        }
    }

    #[must_use]
    pub fn kind(&self) -> LayerKind {
        match self {
            SourceDef::Kmz { .. } => LayerKind::Kmz,
            SourceDef::Shp { .. } => LayerKind::Shp,
            SourceDef::GeoJson { .. } => LayerKind::GeoJson,
            SourceDef::Wms { .. } => LayerKind::Wms,
            SourceDef::ArcGis { .. } => LayerKind::ArcGis,
            SourceDef::Xyz { .. } => LayerKind::Xyz,
            SourceDef::Wmts { .. } => LayerKind::Wmts,
            SourceDef::Apple { .. } => LayerKind::Apple,
            SourceDef::Bing { .. } => LayerKind::Bing,
            SourceDef::MbTiles { .. } => LayerKind::MbTiles,
        }
    }
}

/// Runtime-only companion to a [`Layer`], held in [`TileState::runtime`] keyed by
/// layer id. Never persisted: it is rebuilt on restore (re-parse the file, or
/// rebuild Apple's URL from credentials).
pub enum RuntimeData {
    /// Parsed geometry + rasterized ground overlays for a file layer.
    File {
        data: OverlayData,
        images: Vec<DecodedImage>,
        bounds: Vec<[f64; 4]>,
    },
    /// The live tokenized Apple tile URL.
    Apple { url_template: String },
}

/// A layer: its data-source definition plus display state. The persisted form
/// lives in `overlay::SavedSource`, mapped 1:1 from `source` on save.
#[derive(Clone)]
pub struct Layer {
    pub id: u32,
    pub name: String,
    pub bbox: (f64, f64, f64, f64),
    pub visible: bool,
    /// Restore only these layers when the source is shown again.
    pub(crate) hidden_by_group: bool,
    pub opacity: f32,
    pub source: SourceDef,
}

impl Layer {
    #[must_use]
    pub fn kind(&self) -> LayerKind {
        self.source.kind()
    }
}

/// Inputs in draw order, captured without holding layer locks across I/O.
enum LayerInput {
    Geometry,
    MbTiles(String, u8),
    Remote(RemoteReq),
}

enum LayerTile {
    Geometry,
    Raster(Pixmap),
}

pub struct TileState {
    /// Restored Apple groups wait for the initial refresh before snapshotting URLs.
    pub(crate) apple_ready: std::sync::OnceLock<watch::Receiver<bool>>,
    pub(crate) layers: RwLock<Vec<Layer>>,
    /// Every source edit invalidates in-flight composites and upstream results.
    generation: AtomicU64,
    /// Runtime-only per-layer data (parsed file geometry / rasterized overlays, and
    /// Apple's live URL), keyed by layer id. Rebuilt on restore; never persisted.
    runtime: RwLock<HashMap<u32, RuntimeData>>,
    /// Composited PNG tiles keyed by `(z, x, y)`, bounded by their bytes.
    /// Single-stripe (this server sees modest traffic); `Bytes` so a hit shares
    /// the buffer instead of copying.
    render_cache: server_core::TileCache<(u8, u32, u32)>,
    /// Remote tiles, [`REMOTE_CACHE`] for a running server; keyed by
    /// [`layer_key`] with `server_key`.
    remote_cache: Arc<Mutex<RemoteCache>>,
    server_key: u32,
    /// Each layer's health, keyed by layer id. A layer with no entry has fetched
    /// nothing yet and has no problem.
    pub(crate) health: Mutex<HashMap<u32, LayerHealth>>,
    /// When NIMBY Rails last read the `TileJSON` and last loaded a tile.
    nimby_tilejson: ServedClock,
    nimby_tile: ServedClock,
    next_id: Mutex<u32>,
    port: u16,
    http: reqwest::Client,
    /// Path-keyed read-only `MBTiles` connections, reused across tile requests to
    /// avoid reopening the `SQLite` file on every fetch.
    mbtiles_conns: Mutex<LruCache<String, Arc<Mutex<rusqlite::Connection>>>>,
}

pub struct ServerHandle {
    pub port: u16,
    pub state: Arc<TileState>,
    pub shutdown_tx: watch::Sender<bool>,
}

impl ServerHandle {
    /// Attach the listener to the same state, including edits made while waiting.
    pub(crate) fn try_serve(&mut self) -> std::io::Result<()> {
        let listener = server_core::bind_reusable(self.port)?;
        self.shutdown_tx = server_core::spawn_with_shutdown(listener, router(self.state.clone()));
        Ok(())
    }

    /// Adds a KMZ/Shp/GeoJson layer, returning its new id, or `None` when the file
    /// carries no drawable geometry (no bounding box) and nothing was added.
    #[must_use]
    pub fn add_kmz_layer(&self, data: OverlayData, path: Option<String>, kind: LayerKind) -> Option<u32> {
        let name = data.name.clone().unwrap_or_else(|| "Overlay".to_string());
        let file = FileLayer::geometry(data, path, kind)?;
        Some(self.add_file(file, name))
    }

    pub(crate) fn add_wms_layer(&self, base_url: String, layer_name: String, crs: String, display_name: String) -> u32 {
        let id = self.next_id();
        self.push_layer(Layer {
            id,
            name: display_name,
            bbox: WEB_MERCATOR_EXTENT,
            visible: true,
            hidden_by_group: false,
            opacity: 1.0,
            source: SourceDef::Wms {
                base_url,
                layer_name,
                crs,
            },
        });
        id
    }

    pub(crate) fn add_xyz_layer_with_kind(&self, url_template: String, display_name: String, kind: LayerKind) -> u32 {
        let id = self.next_id();
        let source = match kind {
            LayerKind::Wmts => SourceDef::Wmts { url_template },
            LayerKind::Bing => SourceDef::Bing { url_template },
            LayerKind::Apple => {
                let sat = url_template.contains(APPLE_SAT_MARKER);
                self.state.runtime.write().unpoison().insert(id, RuntimeData::Apple { url_template });
                SourceDef::Apple { sat }
            }
            _ => SourceDef::Xyz { url_template },
        };
        self.push_layer(Layer {
            id,
            name: display_name,
            bbox: WEB_MERCATOR_EXTENT,
            visible: true,
            hidden_by_group: false,
            opacity: 1.0,
            source,
        });
        id
    }

    pub(crate) fn add_arcgis_layer(&self, base_url: String, service_name: String, display_name: String) -> u32 {
        let id = self.next_id();
        self.push_layer(Layer {
            id,
            name: display_name,
            bbox: WEB_MERCATOR_EXTENT,
            visible: true,
            hidden_by_group: false,
            opacity: 1.0,
            source: SourceDef::ArcGis {
                base_url,
                service_name,
            },
        });
        id
    }

    pub fn add_mbtiles_layer(&self, path: String, display_name: String) -> CommandResult<u32> {
        Ok(self.add_file(FileLayer::mbtiles(path)?, display_name))
    }

    /// Adds a saved layer whose source couldn't be restored (a missing file, an
    /// `MBTiles` that won't open), with `problem` saying why. It draws nothing,
    /// keeps its place, name and settings, and is saved back like any other layer,
    /// so the user can fix or remove it instead of losing it.
    #[must_use]
    pub fn add_unavailable_layer(
        &self,
        source: SourceDef,
        display_name: String,
        problem: LayerProblem,
    ) -> u32 {
        let id = self.next_id();
        self.push_layer(Layer {
            id,
            name: display_name,
            bbox: WEB_MERCATOR_EXTENT,
            visible: true,
            hidden_by_group: false,
            opacity: 1.0,
            source,
        });
        self.state
            .health
            .lock()
            .unpoison()
            .insert(id, LayerHealth::unavailable(problem));
        id
    }

    /// Append a layer and invalidate the render cache.
    fn push_layer(&self, layer: Layer) {
        self.state.layers.write().unpoison().push(layer);
        self.clear_cache();
    }

    pub(crate) fn remove_layer(&self, id: u32) -> bool {
        let mut layers = self.state.layers.write().unpoison();
        let before = layers.len();
        layers.retain(|l| l.id != id);
        let removed = layers.len() < before;
        drop(layers);
        if removed {
            self.state.runtime.write().unpoison().remove(&id);
            self.invalidate_layer(id);
            self.state.health.lock().unpoison().remove(&id);
        }
        removed
    }

    /// Remove a layer and hand back its definition plus any runtime data, so the
    /// caller can move both to another group's server.
    #[must_use]
    pub fn take_layer(&self, id: u32) -> Option<(Layer, Option<RuntimeData>, Option<LayerHealth>)> {
        let mut layers = self.state.layers.write().unpoison();
        let idx = layers.iter().position(|l| l.id == id)?;
        let layer = layers.remove(idx);
        drop(layers);
        let runtime = self.state.runtime.write().unpoison().remove(&id);
        self.invalidate_layer(id);
        let health = self.state.health.lock().unpoison().remove(&id);
        Some((layer, runtime, health))
    }

    pub(crate) fn move_layer_up(&self, id: u32) -> bool {
        let mut layers = self.state.layers.write().unpoison();
        let Some(idx) = layers.iter().position(|l| l.id == id) else { return false };
        if idx == 0 { return false; }
        layers.swap(idx, idx - 1);
        drop(layers);
        self.clear_cache();
        true
    }

    pub(crate) fn move_layer_down(&self, id: u32) -> bool {
        let mut layers = self.state.layers.write().unpoison();
        let Some(idx) = layers.iter().position(|l| l.id == id) else { return false };
        if idx + 1 >= layers.len() { return false; }
        layers.swap(idx, idx + 1);
        drop(layers);
        self.clear_cache();
        true
    }

    /// Layer ids and cache keys are local to each server. Never reuse the
    /// source id: it can already belong to a layer at the destination.
    pub fn insert_layer(
        &self,
        mut layer: Layer,
        runtime: Option<RuntimeData>,
        health: Option<LayerHealth>,
    ) {
        layer.id = self.next_id();
        if let Some(health) = health {
            self.state.health.lock().unpoison().insert(layer.id, health);
        }
        if let Some(rt) = runtime {
            self.state.runtime.write().unpoison().insert(layer.id, rt);
        }
        self.state.layers.write().unpoison().push(layer);
        self.clear_cache();
    }

    /// Set an Apple layer's live tokenized URL. The URL is runtime-only (never
    /// persisted), so it is stored in the runtime cache rather than the definition.
    pub fn update_apple_url(&self, id: u32, url_template: String) {
        self.state.runtime.write().unpoison().insert(id, RuntimeData::Apple { url_template });
        self.invalidate_layer(id);
    }

    pub fn rename_layer(&self, id: u32, name: String) {
        let mut layers = self.state.layers.write().unpoison();
        if let Some(layer) = layers.iter_mut().find(|l| l.id == id) {
            layer.name = name;
        }
    }

    pub(crate) fn set_layer_visible(&self, id: u32, visible: bool) -> bool {
        self.restore_visibility(id, visible, false)
    }

    pub(crate) fn restore_visibility(&self, id: u32, visible: bool, hidden_by_group: bool) -> bool {
        let mut layers = self.state.layers.write().unpoison();
        if let Some(layer) = layers.iter_mut().find(|l| l.id == id) {
            layer.visible = visible;
            layer.hidden_by_group = !visible && hidden_by_group;
            drop(layers);
            self.clear_cache();
            true
        } else {
            false
        }
    }

    pub fn set_all_visible(&self, visible: bool) {
        let mut layers = self.state.layers.write().unpoison();
        // An all-off legacy source has no remembered selection. Its eye
        // still provides a way to show all maps.
        let restore = visible
            && layers
                .iter()
                .any(|layer| layer.hidden_by_group || layer.visible);
        for layer in layers.iter_mut() {
            if visible {
                layer.visible |= !restore || layer.hidden_by_group;
                layer.hidden_by_group = false;
            } else {
                layer.hidden_by_group |= layer.visible;
                layer.visible = false;
            }
        }
        drop(layers);
        self.clear_cache();
    }

    pub(crate) fn set_layer_opacity(&self, id: u32, opacity: f32) -> bool {
        let mut layers = self.state.layers.write().unpoison();
        if let Some(layer) = layers.iter_mut().find(|l| l.id == id) {
            layer.opacity = opacity.clamp(0.0, 1.0);
            drop(layers);
            self.clear_cache();
            true
        } else {
            false
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    fn next_id(&self) -> u32 {
        let mut next = self.state.next_id.lock().unpoison();
        let id = *next;
        *next += 1;
        id
    }

    pub fn clear_cache(&self) {
        self.state.generation.fetch_add(1, Ordering::AcqRel);
        self.state.render_cache.clear();
    }

    fn invalidate_layer(&self, layer_id: u32) {
        // No fetch may see the new generation with the previous URL's cached bytes.
        let mut cache = self.state.remote_cache.lock().unpoison();
        cache.evict_layer(layer_key(self.state.server_key, layer_id));
        self.clear_cache();
    }

    /// The health of layer `id`; a layer that has fetched nothing yet is healthy.
    #[must_use]
    pub fn layer_health(&self, id: u32) -> LayerHealth {
        self.state
            .health
            .lock()
            .unpoison()
            .get(&id)
            .cloned()
            .unwrap_or_default()
    }

    /// When NIMBY Rails last read this group's `TileJSON` and loaded its tiles.
    #[must_use]
    pub fn nimby_activity(&self) -> NimbyActivity {
        NimbyActivity {
            tilejson: self.state.nimby_tilejson.get(),
            tile: self.state.nimby_tile.get(),
        }
    }
}

/// Starts a group server on its fixed `port`. A port that stays taken fails with
/// the reason (see [`server_core::bind_with_retry`]); the server never moves to
/// another port, since NIMBY Rails saved its URLs with this one.
pub async fn start(port: u16) -> Result<ServerHandle, server_core::BindError> {
    let listener = server_core::bind_with_retry(port).await?;
    let state = new_state(port, Arc::clone(&REMOTE_CACHE));
    let shutdown_tx = server_core::spawn_with_shutdown(listener, router(Arc::clone(&state)));

    Ok(ServerHandle {
        port,
        state,
        shutdown_tx,
    })
}

/// A group server's routes over `state`.
fn router(state: Arc<TileState>) -> Router {
    Router::new()
        .route("/tilejson.json", get(serve_tilejson))
        .route("/{z}/{x}/{y}", get(serve_tile))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// A group whose fixed port is unavailable can still be edited and saved.
pub(crate) fn detached(port: u16) -> ServerHandle {
    let (shutdown_tx, _) = watch::channel(false);
    ServerHandle {
        port,
        state: new_state(port, Arc::clone(&REMOTE_CACHE)),
        shutdown_tx,
    }
}

/// A remote cache of its own, for tests that must not share [`REMOTE_CACHE`].
#[cfg(test)]
fn own_remote_cache() -> Arc<Mutex<RemoteCache>> {
    Arc::new(Mutex::new(RemoteCache::new(REMOTE_CACHE_BYTES)))
}

fn new_state(port: u16, remote_cache: Arc<Mutex<RemoteCache>>) -> Arc<TileState> {
    Arc::new(TileState {
        apple_ready: std::sync::OnceLock::new(),
        layers: RwLock::new(Vec::new()),
        generation: AtomicU64::new(0),
        runtime: RwLock::new(HashMap::new()),
        render_cache: server_core::TileCache::with_max_bytes(RENDER_CACHE_BYTES, 1),
        remote_cache,
        server_key: NEXT_SERVER_KEY.fetch_add(1, Ordering::Relaxed),
        health: Mutex::new(HashMap::new()),
        nimby_tilejson: ServedClock::default(),
        nimby_tile: ServedClock::default(),
        next_id: Mutex::new(0),
        port,
        http: reqwest::Client::builder()
            .user_agent(server_core::USER_AGENT)
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .connect_timeout(TILE_CONNECT_TIMEOUT)
            .build()
            .unwrap_or_default(),
        mbtiles_conns: server_core::lru_cache(MBTILES_CONN_CACHE),
    })
}

/// Tracings can be almost entirely transparent. Leave blank runs on the
/// allocator's shared zero pages, and store visible pixels premultiplied as
/// required by `tiny-skia`, including along translucent edges.
fn tracing_pixmap(bytes: &[u8]) -> Option<Pixmap> {
    let rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    let mut pixmap = Pixmap::new(rgba.width(), rgba.height())?;
    #[cfg(target_os = "linux")]
    prefer_small_pages(pixmap.data_mut());
    for (dst, src) in pixmap.pixels_mut().iter_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = src.0;
        if a != 0 {
            *dst = tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
        }
    }
    Some(pixmap)
}

/// With transparent huge pages a single ink pixel can commit 2 MiB of RAM.
#[cfg(target_os = "linux")]
fn prefer_small_pages(bytes: &mut [u8]) {
    use std::ffi::{c_int, c_void};

    const MADV_NOHUGEPAGE: c_int = 15;
    unsafe extern "C" {
        fn getpagesize() -> c_int;
        fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
    }
    // SAFETY: getpagesize has no preconditions and returns a power of two.
    let page = unsafe { getpagesize() } as usize;
    let offset = bytes.as_ptr().align_offset(page);
    let len = bytes.len().saturating_sub(offset) / page * page;
    if len > 0 {
        // SAFETY: only whole pages within this exclusive buffer. The advice
        // changes no data and is optional on kernels without huge pages.
        unsafe { madvise(bytes[offset..].as_mut_ptr().cast(), len, MADV_NOHUGEPAGE) };
    }
}

fn decode_images(data: &OverlayData) -> Vec<DecodedImage> {
    data.ground_overlays
        .iter()
        .filter_map(|go| {
            let img_bytes = data.images.get(&go.href).or_else(|| {
                let basename = go.href.rsplit('/').next()?;
                data.images
                    .iter()
                    .find(|(k, _)| k.ends_with(basename))
                    .map(|(_, v)| v)
            })?;

            Some(DecodedImage {
                pixmap: tracing_pixmap(img_bytes)?,
                north: go.north,
                south: go.south,
                east: go.east,
                west: go.west,
                rotation: go.rotation,
                footprint: go.footprint(),
            })
        })
        .collect()
}


/// True when the app's own map sent the request.
fn is_preview(headers: &HeaderMap) -> bool {
    headers
        .get(PREVIEW_HEADER)
        .is_some_and(|v| v == PREVIEW_HEADER_VALUE)
}

async fn serve_tilejson(
    State(state): State<Arc<TileState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_preview(&headers) {
        state.nimby_tilejson.mark();
    }
    let port = state.port;
    let tile_url = format!("http://127.0.0.1:{port}/{{z}}/{{x}}/{{y}}");

    let (min_zoom, max_zoom) = (0, MAX_ZOOM);

    let bounds = {
        let layers = state.layers.read().unpoison();
        if layers.is_empty() {
            [-180.0, -85.051_129, 180.0, 85.051_129]
        } else {
            let mut w = f64::MAX;
            let mut s = f64::MAX;
            let mut e = f64::MIN;
            let mut n = f64::MIN;
            for l in layers.iter() {
                w = w.min(l.bbox.0);
                s = s.min(l.bbox.1);
                e = e.max(l.bbox.2);
                n = n.max(l.bbox.3);
            }
            [w, s, e, n]
        }
    };

    let center_lon = (bounds[0] + bounds[2]) / 2.0;
    let center_lat = (bounds[1] + bounds[3]) / 2.0;

    let json = serde_json::json!({
        "tilejson": "3.0.0",
        "tiles": [tile_url],
        "minzoom": min_zoom,
        "maxzoom": max_zoom,
        // NIMBY reads this once per process. New layers can be anywhere.
        "bounds": WEB_MERCATOR_EXTENT,
        "center": [center_lon, center_lat, 10],
        "format": "png",
        "scheme": "xyz",
    });

    (
        StatusCode::OK,
        [("content-type", "application/json")],
        json.to_string().into_bytes(),
    )
}

async fn serve_tile(
    Path((z, x, y)): Path<(u8, u32, u32)>,
    State(state): State<Arc<TileState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let max_coord = 1u32 << z.min(MAX_ZOOM);
    if z > MAX_ZOOM || x >= max_coord || y >= max_coord {
        return (StatusCode::BAD_REQUEST, [("content-type", "text/plain")], Bytes::from_static(b"invalid tile coordinates"));
    }
    if !is_preview(&headers) {
        state.nimby_tile.mark();
    }

    if let Some(png) = state.render_cache.get(&(z, x, y)) {
        return (StatusCode::OK, [("content-type", "image/png")], png);
    }

    if let Some(ready) = state.apple_ready.get()
        && !*ready.borrow()
        && state
            .layers
            .read()
            .unpoison()
            .iter()
            .any(|l| l.visible && l.kind() == LayerKind::Apple)
    {
        // No render permit or layer lock is held while the key is fetched.
        let _ = ready.clone().wait_for(|done| *done).await;
    }
    let _slot = RENDER_PERMITS
        .acquire()
        .await
        .expect("render slots stay open");
    // Another request may have filled the cache while we waited.
    if let Some(png) = state.render_cache.get(&(z, x, y)) {
        return (StatusCode::OK, [("content-type", "image/png")], png);
    }
    let generation = state.generation.load(Ordering::Acquire);
    let inputs = visible_inputs(&state);
    let fetches = futures::stream::iter(inputs)
        .map(|(id, opacity, input)| {
            let state = &state;
            async move {
                let tile = match input {
                    LayerInput::Remote(req) => {
                        remote_layer_tile(state, generation, id, &req, z, x, y)
                            .await
                            .map(LayerTile::Raster)
                    }
                    LayerInput::MbTiles(path, max_zoom) => {
                        mbtiles_tile(state, &path, max_zoom, z, x, y)
                            .map(LayerTile::Raster)
                            .ok_or(LayerProblem::NoTilesHere)
                    }
                    LayerInput::Geometry => Ok(LayerTile::Geometry),
                };
                (id, opacity, tile)
            }
        })
        .buffered(LAYER_FETCHES);
    let mut fetches = std::pin::pin!(fetches);
    let mut composite = Composite::new(z, x, y);
    let mut failed = false;
    while let Some((id, opacity, tile)) = fetches.next().await {
        match tile {
            Ok(LayerTile::Geometry) => composite.draw_file(&state, id, opacity),
            Ok(LayerTile::Raster(tile)) => composite.draw_raster(&tile, opacity),
            // Sparse coverage is a complete answer for this coordinate.
            Err(LayerProblem::NoTilesHere) => {}
            Err(_) => failed = true,
        }
    }
    let current = || state.generation.load(Ordering::Acquire) == generation;
    if is_preview(&headers) && (failed || !current()) {
        // The preview backs off on 5xx. NIMBY still gets the layers that drew.
        return (
            StatusCode::BAD_GATEWAY,
            [("content-type", "text/plain")],
            Bytes::from_static(b"incomplete tile"),
        );
    }
    let png = Bytes::from(composite.into_png());
    if !failed {
        state.render_cache.put_if((z, x, y), png.clone(), current);
    }
    (StatusCode::OK, [("content-type", "image/png")], png)
}

fn visible_inputs(state: &TileState) -> Vec<(u32, f32, LayerInput)> {
    let layers = state.layers.read().unpoison();
    let runtime = state.runtime.read().unpoison();
    layers
        .iter()
        .filter(|layer| layer.visible)
        .filter_map(|layer| {
            let input = match &layer.source {
                SourceDef::Kmz { .. } | SourceDef::Shp { .. } | SourceDef::GeoJson { .. } => {
                    LayerInput::Geometry
                }
                SourceDef::MbTiles { path, max_zoom } => {
                    LayerInput::MbTiles(path.clone(), *max_zoom)
                }
                SourceDef::Wms {
                    base_url,
                    layer_name,
                    crs,
                } => LayerInput::Remote(RemoteReq::Wms(
                    base_url.clone(),
                    layer_name.clone(),
                    crs.clone(),
                )),
                SourceDef::ArcGis {
                    base_url,
                    service_name,
                } => LayerInput::Remote(RemoteReq::ArcGis(base_url.clone(), service_name.clone())),
                SourceDef::Xyz { url_template }
                | SourceDef::Wmts { url_template }
                | SourceDef::Bing { url_template } => {
                    LayerInput::Remote(RemoteReq::Xyz(url_template.clone(), layer.kind()))
                }
                SourceDef::Apple { .. } => {
                    let RuntimeData::Apple { url_template } = runtime.get(&layer.id)? else {
                        return None;
                    };
                    LayerInput::Remote(RemoteReq::Xyz(url_template.clone(), LayerKind::Apple))
                }
            };
            Some((layer.id, layer.opacity, input))
        })
        .collect()
}

/// An `MBTiles` layer's tile, read from its file.
fn mbtiles_tile(
    state: &TileState,
    path: &str,
    max_zoom: u8,
    z: u8,
    x: u32,
    y: u32,
) -> Option<Pixmap> {
    let conn = mbtiles_conn(state, path)?;
    let tms_y = turnout_core::geo::tms_y(z, y);
    read_mbtiles_tile(&conn.lock().unpoison(), z, x, tms_y, max_zoom)
}

/// Decode before recording a successful fetch or sharing the upstream bytes.
async fn remote_layer_tile(
    state: &TileState,
    generation: u64,
    id: u32,
    req: &RemoteReq,
    z: u8,
    x: u32,
    y: u32,
) -> Result<Pixmap, LayerProblem> {
    let decode = |bytes: &[u8]| {
        fetch::decode_remote_bytes(bytes).ok_or_else(|| {
            LayerProblem::ServerMessage("The server did not return a readable image".into())
        })
    };
    if let Some(cached) = get_remote_cached(state, id, z, x, y) {
        return decode(&cached);
    }
    if let Some(health) = state.health.lock().unpoison().get_mut(&id) {
        health.allow_fetch(std::time::Instant::now())?;
    }
    let client = &state.http;
    let fetched = match req {
        RemoteReq::Wms(url, layer, crs) => fetch_wms_tile(client, url, layer, crs, z.into(), x, y)
            .await
            .map(Some),
        RemoteReq::ArcGis(url, svc) => fetch_arcgis_tile(client, url, svc, z.into(), x, y)
            .await
            .map(Some),
        RemoteReq::Xyz(tpl, _) => fetch_xyz_tile(client, tpl, z.into(), x, y).await,
    };
    let tile = fetched.and_then(|encoded| {
        let Some(mut encoded) = encoded else {
            return Ok(None);
        };
        let tile = decode(&encoded)?;
        encoded.shrink_to_fit();
        put_remote_cached(state, generation, id, z, x, y, Bytes::from(encoded));
        Ok(Some(tile))
    });
    let mut health = state.health.lock().unpoison();
    if state.generation.load(Ordering::Acquire) == generation {
        let report = health
            .entry(id)
            .or_default()
            .record(tile.as_ref().map(|_| ()));
        drop(health);
        if let Some(report) = report {
            report.log(state.port, id, req);
        }
    }
    // A 204 is successful sparse coverage, including the first tile requested.
    tile?.ok_or(LayerProblem::NoTilesHere)
}
