use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use image::{ImageBuffer, Rgba};
use lru::LruCache;
use tokio::sync::{oneshot, watch};
use tower_http::cors::CorsLayer;
use turnout_core::tile_cover::TileId;

use crate::activity::Outcome;
use crate::basemap_tiles::BaseMapTiles;
use crate::error::{CommandError, CommandResult};
use crate::orm_watchdog::{RenderWatch, WATCHDOG_INTERVAL, WorkerSlot};
use crate::server_core::{self, UnpoisonExt};
use crate::telemetry::{RenderSample, RenderTiming, TileLabel, TileOutcome, TileTrace};

pub(crate) const PREFERRED_PORT: u16 = 17854;
/// Host serving `OpenRailwayMap` vector tiles, glyphs and sprites. Overridable in
/// the settings for users running a self-hosted `OpenRailwayMap` stack.
pub const DEFAULT_ORM_BASE: &str = "https://orm.sorlie.io";
/// Host baked into the tile, sprite and glyph URLs of the bundled `orm.json` by
/// `scripts/build_orm_style.py`. The runtime replaces it with the configured base.
pub const STYLE_SOURCE_BASE: &str = "https://openrailwaymap.app";
/// Encoded PNG bytes the tile cache keeps, across every stripe. Tiles range from
/// under a kilobyte to over 100 KB, so the bound is on bytes, not entries.
const PNG_CACHE_BYTES: usize = 48 * 1024 * 1024;
/// Render worker threads, each with its own mbgl renderer. One renderer peaks at
/// about 300-330 MiB footprint while rendering and keeps 90-135 MiB after (macOS,
/// `scripts/measure_memory.py renderer`); a second adds about 120 MiB peak and
/// 110-155 MiB held for 10-30% more tiles per second, which the app's 500 MB
/// memory ceiling has no room for.
const WORKER_COUNT: usize = 1;
/// PNG encoder threads, sized from the CPU at startup. Encoding a tile is cheap
/// (~1-2ms) next to a render, so a small pool keeps encode off the render path's
/// critical path without oversubscribing.
const ENCODER_COUNT_MIN: usize = 2;
const ENCODER_COUNT_MAX: usize = 4;
/// HTTP request-handling threads. Kept modest — handlers are lightweight (lock,
/// enqueue, await); rendering happens on the dedicated worker threads.
const HTTP_WORKER_THREADS: usize = 4;
/// Max pending client-driven renders. Protect the centre of the preview and
/// the most recent NIMBY requests when the queue fills.
const MAIN_QUEUE_CAP: usize = 64;
/// Rendered tiles waiting for a PNG encoder. Each holds its raw pixels (1 MiB at
/// 512 px); a full queue makes the render worker wait for an encoder instead of
/// piling up images.
const ENCODE_QUEUE_CAP: usize = 4;
/// Max pending speculative neighbour renders. Drained only when the main queue is
/// empty (a pan pause), so they never delay a real request.
const PREFETCH_QUEUE_CAP: usize = 128;
/// mbgl ambient cache size for fetched MVT tiles (online revisits avoid re-fetch).
/// The cache is a SQLite file on disk: its size limit only decides when mbgl
/// evicts rows, and renderer memory is the same at 16 and 512 MiB.
const MBGL_CACHE_BYTES: u64 = 512 * 1024 * 1024;
const TILE_SIZE: u32 = 512;
/// Tile URLs ending in `@1x.png` or `@2x.png` are for a screen (the preview map).
/// They render at 100% of [`NIMBY_SCALE_KEY`] so the preview keeps the website's
/// scale. Both render at [`PIXEL_RATIO`], as the same tile: a sharp `@2x` tile
/// needs a renderer of its own, about 120 MB more, and the preview asks for `@1x`
/// only. A URL without one is for NIMBY Rails.
const SCREEN_SUFFIXES: [&str; 2] = ["@1x", "@2x"];
/// Marks a screen tile's style key. A prefix keeps the key's URL options
/// (`orm?tracks=maxspeed`) last, where they are parsed.
const SCREEN_KEY_PREFIX: &str = "screen:";
/// The option that sizes lines, labels and icons in the tiles NIMBY Rails gets, in
/// percent. NIMBY shows each 512 px tile at 256 to 512 screen pixels (it treats
/// them as 256 px tiles), so at 100 its overlay is 0.5 to 1x the website's size.
const NIMBY_SCALE_KEY: &str = "nimbyScale";
const NIMBY_SCALE_SCREEN: u32 = 100;

/// A style key's view, zoom, pixel ratio and client, for telemetry.
fn tile_label(style: &str, z: u8) -> TileLabel<'_> {
    let (screen, rest) = split_screen(style);
    let (view, _) = split_style_key(rest);
    TileLabel {
        view,
        zoom: z,
        pixel_ratio: PIXEL_RATIO,
        client: if screen { "preview" } else { "nimby" },
    }
}

/// The style key for a screen tile of `style`.
fn screen_key(style: &str) -> Arc<str> {
    Arc::from(format!("{SCREEN_KEY_PREFIX}{style}"))
}

/// Whether a style key is a screen tile's, and the key without its screen mark.
fn split_screen(style: &str) -> (bool, &str) {
    style
        .strip_prefix(SCREEN_KEY_PREFIX)
        .map_or((false, style), |rest| (true, rest))
}
/// PNG settings for rendered tiles. Default deflate without a filter packs the
/// overlay's flat colour runs best: on 210 tiles from every view it writes 4x fewer
/// bytes than `Fast` (worst tile 139 KB against 1,049 KB) and no tile grows. The
/// PNG filters shrink the total less and make up to 46% of tiles bigger.
const PNG_COMPRESSION: image::codecs::png::CompressionType =
    image::codecs::png::CompressionType::Default;
const PNG_FILTER: image::codecs::png::FilterType = image::codecs::png::FilterType::NoFilter;
/// The encode buffer's starting size, about a typical tile's PNG.
const PNG_BUFFER_START: usize = 48 * 1024;
const MAX_NATIVE_ZOOM: u8 = 19;
/// Rendered z19 parents kept for overzoom reuse. All children of one parent (4 at
/// z20, 16 at z21, 64 at z22) crop from a single render instead of each triggering
/// their own. A handful of parents cover a deep-zoom viewport plus panning slack.
const PARENT_CACHE_CAPACITY: usize = 32;
const RENDER_TIMEOUT_SECS: u64 = 30;
/// The pixel ratio every tile renders at. A renderer holds its own GPU device and
/// mbgl caches and serves every style key, so a worker keeps one.
const PIXEL_RATIO: f32 = 1.0;
/// A worker drops its renderer once it has rendered nothing for this long, and
/// builds it again for the next tile: a style load, 0.2 s on an M5 Max. An idle
/// renderer holds 80-150 MiB of the app's footprint on macOS.
const RENDERER_IDLE: Duration = Duration::from_secs(60);
/// How long after renderers are dropped the watchdog trims the heap. Their memory
/// is freed on mbgl's threads after the drop, so an immediate trim finds little.
const TRIM_DELAY: Duration = Duration::from_secs(5);
/// Pause after a renderer build fails on a GPU that has worked before, so a worker
/// under GPU memory pressure doesn't spin on rebuilds.
const RENDERER_RETRY_DELAY: Duration = Duration::from_millis(250);
const STATS_INTERVAL: u64 = 50;
/// A few screenfuls can leave tens of MiB of free pages in glibc's arenas.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const TRIM_INTERVAL_TILES: u64 = 50;
/// A render slower than this (ms) counts toward the sustained-slow signal. Healthy
/// hardware renders a tile in tens of ms; seconds means a software fallback.
const SLOW_RENDER_MS: u128 = 2000;
/// How many slow renders a process takes before one Sentry event flags the install
/// as slow (usually a software Vulkan fallback). High enough to ignore a cold cache
/// or a one-off stall, low enough to catch a user who notices the lag.
const SLOW_RENDER_STREAK: u64 = 20;
const WORKER_RESTART_DELAY_SECS: u64 = 1;
/// Cap on consecutive panic-restarts of a render worker. Past this it stays down
/// rather than spinning forever (each restart burns a `WORKER_RESTART_DELAY_SECS`
/// sleep + a re-render attempt); the renderer degrades to fewer workers.
const MAX_WORKER_RESTARTS: u32 = 10;
/// How long dropping the [`OrmHandle`] waits for the render workers to finish
/// their current render and drop their renderers. A hung render is left behind.
const WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Bound the wait for HTTP connections to drain once the listener closes.
const HTTP_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const CACHE_CONTROL: &str = "public, max-age=3600";
/// Number of independently locked PNG cache shards. Requests are spread across
/// shards by key hash so lookups and inserts rarely contend on a single lock.
const CACHE_STRIPES: usize = 8;
/// Poll interval and attempt count for `get_orm_port` while the server binds on
/// its background runtime. 40 × 50ms = 2s, comfortably longer than bind latency.
const PORT_WAIT_INTERVAL_MS: u64 = 50;
const PORT_WAIT_ATTEMPTS: u32 = 40;
/// Upper bound for requested zoom; guards the bit shifts in overzoom and TMS
/// row-flip math against absurd zoom values in request paths.
const MAX_REQUEST_ZOOM: u8 = 22;
/// Per-worker memory of recently failed keys, granting each tile one transparent
/// requeue before its waiters get a hard failure.
const FAILED_KEY_MEMORY: usize = 64;
/// Links whose NIMBY Rails activity is kept, least recently used dropped first.
/// A player has a handful; the bound only stops made-up queries growing it.
const NIMBY_LINKS_CAP: usize = 64;

// One unified ORM overlay style. The view/coloring mode and every display option
// are driven by `global-state` (the `tracks` key selects the mode), matching
// openrailwaymap.app, which serves a single style and only changes global-state.
pub(crate) const STYLES: &[(&str, &str)] = &[
    ("orm", include_str!("../resources/orm/orm.json")),
];

type Key = (Arc<str>, u8, u32, u32);
type RawImage = ImageBuffer<Rgba<u8>, Vec<u8>>;
type Waiters = HashMap<Key, Vec<oneshot::Sender<TileResult>>>;
/// Shared cache of rendered z19 parent images for overzoom reuse, keyed by
/// `(style, parent_x, parent_y)`. Each entry carries the render generation so a
/// parent left over from before a base URL or option change is treated as a miss
/// rather than cropped into a stale child (the same guard the encoder applies).
type ParentKey = (Arc<str>, u32, u32);
type ParentCache = Mutex<LruCache<ParentKey, (u64, Arc<RawImage>)>>;

/// Outcome delivered to a tile request's waiters. `Evicted` is distinct from
/// `Failed` so the HTTP layer can answer 204 (revisit re-requests) rather than
/// 500 (which GL JS never retries) when a queued request is dropped on overflow.
#[derive(Clone)]
enum TileResult {
    /// The tile, with when its render and encode ran. A tile another worker had
    /// already rendered carries no timing.
    Png(Bytes, Option<RenderTiming>),
    Evicted,
    Failed,
}

/// The PNG tile cache: a hash-striped shared [`server_core::TileCache`] keyed by
/// `(style, z, x, y)`, holding [`PNG_CACHE_BYTES`] across `CACHE_STRIPES` shards.
type TileCache = server_core::TileCache<Key>;

fn png_cache() -> TileCache {
    TileCache::with_max_bytes(PNG_CACHE_BYTES, CACHE_STRIPES)
}

/// Encodes a rendered tile as PNG, in a buffer trimmed to the PNG's length. The
/// tile cache counts a tile's length, while a [`Bytes`] made from a `Vec` keeps
/// the whole allocation: untrimmed, an empty 1 KB tile would hold
/// [`PNG_BUFFER_START`] and a large one up to twice its length.
pub(crate) fn encode_png(raw: &RawImage) -> Option<Vec<u8>> {
    let mut png = Vec::with_capacity(PNG_BUFFER_START);
    let encoder =
        image::codecs::png::PngEncoder::new_with_quality(&mut png, PNG_COMPRESSION, PNG_FILTER);
    raw.write_with_encoder(encoder).ok()?;
    png.shrink_to_fit();
    Some(png)
}

/// The queue from the render workers to the PNG encoders, holding at most
/// [`ENCODE_QUEUE_CAP`] tiles.
fn encode_channel() -> (
    std::sync::mpsc::SyncSender<EncodeJob>,
    std::sync::mpsc::Receiver<EncodeJob>,
) {
    std::sync::mpsc::sync_channel(ENCODE_QUEUE_CAP)
}

/// The per-mode URLs saved NIMBY Rails sources still use, each a view: the `orm`
/// style with the named [`CLASSIC_PRESETS`] entry over the shared option state.
///
/// [`CLASSIC_PRESETS`]: turnout_core::orm_presets::CLASSIC_PRESETS
const VIEWS: &[(&str, &str)] = &[
    ("standard", "Infrastructure"),
    ("speed", "Speed"),
    ("signals", "Signals"),
    ("electrification", "Electrification"),
    ("track", "Track"),
    ("operator", "Operator"),
    ("route", "Route"),
];

fn canonical_style(name: &str) -> Arc<str> {
    if STYLES.iter().chain(VIEWS).any(|(n, _)| *n == name) {
        Arc::from(name)
    } else {
        Arc::from("orm")
    }
}

/// The style key a tile request renders with: the style or view, plus, when the
/// URL carries ORM options, their canonical query (`orm?tracks=maxspeed`), so equal
/// settings share renderers and cached tiles. A query that names no option, like
/// the preview map's cache-busting `v=3`, follows the app's settings.
fn style_key(name: &str, query: Option<&str>) -> Arc<str> {
    let base = canonical_style(name);
    let Some(query) = query else { return base };
    let defaults = url_base_state(&base);
    if !turnout_core::orm_url::names_option(query, &defaults) {
        return base;
    }
    let options = turnout_core::orm_url::canonical(query, &defaults);
    Arc::from(format!("{base}?{options}"))
}

/// A style key's style or view name, and its URL options if it has any.
fn split_style_key(style: &str) -> (&str, Option<&str>) {
    match style.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (style, None),
    }
}

/// The options a URL's query applies to: the style's defaults, with a view's
/// preset on top, independent of the app's current settings.
fn url_base_state(view: &str) -> serde_json::Map<String, serde_json::Value> {
    static DEFAULTS: OnceLock<serde_json::Map<String, serde_json::Value>> = OnceLock::new();
    view_preset_state(DEFAULTS.get_or_init(embedded_default_state), view)
}

/// The [`STYLES`] entry a style or view renders from. Views and unknown names
/// render from `orm`, so views need no style files of their own.
fn source_entry(name: &str) -> &'static (&'static str, &'static str) {
    let (base, _) = split_style_key(name);
    STYLES.iter().find(|(n, _)| *n == base).unwrap_or(&STYLES[0])
}

/// The style JSON of `name`'s [`source_entry`].
fn style_json(name: &str) -> &'static str {
    source_entry(name).1
}

/// The option state `style` renders with. A style key with URL options renders
/// those options over the style's defaults. Otherwise it is the shared state, with a
/// view's preset keys (`tracks` and the details) replaced by its preset's values;
/// every other key (`levels`, `theme`, `date`, `show*`) follows the shared state.
fn view_state(
    shared: &serde_json::Map<String, serde_json::Value>,
    style: &str,
) -> serde_json::Map<String, serde_json::Value> {
    match split_style_key(style) {
        (view, Some(query)) => turnout_core::orm_url::decode(query, &url_base_state(view)),
        (view, None) => view_preset_state(shared, view),
    }
}

/// `base` with a view's preset keys replaced by its preset's values.
fn view_preset_state(
    base: &serde_json::Map<String, serde_json::Value>,
    style: &str,
) -> serde_json::Map<String, serde_json::Value> {
    let mut state = base.clone();
    let preset = VIEWS
        .iter()
        .find(|(name, _)| *name == style)
        .and_then(|(_, preset)| turnout_core::orm_presets::classic_state(preset));
    state.extend(preset.into_iter().flatten());
    state
}

/// Computes the z19 ancestor tile coordinates for a given tile.
/// Returns the tile's own coordinates when z <= `MAX_NATIVE_ZOOM`.
fn parent_coords(z: u8, x: u32, y: u32) -> (u8, u32, u32) {
    if z > MAX_NATIVE_ZOOM {
        let dz = z - MAX_NATIVE_ZOOM;
        (MAX_NATIVE_ZOOM, x >> dz, y >> dz)
    } else {
        (z, x, y)
    }
}

/// The tile x, and whether its URL is a screen tile's (`1234@1x.png`) rather
/// than NIMBY Rails' (`1234.png`).
fn tile_x(x_png: &str) -> (u32, bool) {
    let x = x_png.strip_suffix(".png").unwrap_or(x_png);
    let (x, screen) = SCREEN_SUFFIXES
        .iter()
        .find_map(|suffix| x.strip_suffix(suffix).map(|x| (x, true)))
        .unwrap_or((x, false));
    (x.parse().unwrap_or(0), screen)
}

/// Crops the quadrant of a z19 rendered image that corresponds to (z, x, y)
/// and upscales it to the parent's size.
fn crop_and_upscale(img: &RawImage, z: u8, x: u32, y: u32) -> RawImage {
    let dz = z - MAX_NATIVE_ZOOM;
    let s = 1u32.checked_shl(u32::from(dz)).unwrap_or(u32::MAX);
    let size = img.width();
    let sub_size = size.checked_div(s).unwrap_or(0);
    if sub_size == 0 {
        return img.clone();
    }
    let off_x = (x % s) * sub_size;
    let off_y = (y % s) * sub_size;
    let cropped = image::imageops::crop_imm(img, off_x, off_y, sub_size, sub_size);
    // SubImage<I> derefs to SubImageInner<I> which implements GenericImageView.
    image::imageops::resize(&*cropped, size, size, image::imageops::FilterType::Triangle)
}

pub(crate) fn extract_panic_message(e: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        return (*s).to_string();
    }
    if let Some(s) = e.downcast_ref::<String>() {
        return s.clone();
    }
    "unknown panic".to_string()
}

/// `main` serves the preview centre-out (FIFO) and NIMBY newest-first.
/// The preview drops requests outside the view, NIMBY keeps them open.
/// `prefetch` holds speculative neighbour tiles and is only drained when `main` is
/// empty. Both are bounded (see the `*_QUEUE_CAP` constants).
struct Queues {
    main: VecDeque<Key>,
    prefetch: VecDeque<Key>,
}

/// Coalesces in-flight render requests. Workers block on `cv`/`queues`; the HTTP
/// handler queues screen tiles at the front and NIMBY tiles at the back.
/// Workers take the back first.
struct Dispatch {
    queues: Mutex<Queues>,
    waiters: Mutex<Waiters>,
    downloads: Arc<Mutex<crate::orm_net::Lookahead>>,
    cv: Condvar,
    /// Set once, under the `queues` lock, when the server stops: workers return
    /// and drop their renderers.
    stopping: AtomicBool,
    /// Render worker threads still running, and the signal of each one ending.
    running: Mutex<usize>,
    stopped: Condvar,
}

impl Dispatch {
    fn new() -> Self {
        Self {
            queues: Mutex::new(Queues {
                main: VecDeque::new(),
                prefetch: VecDeque::new(),
            }),
            waiters: Mutex::new(HashMap::new()),
            downloads: Arc::default(),
            cv: Condvar::new(),
            stopping: AtomicBool::new(false),
            running: Mutex::new(0),
            stopped: Condvar::new(),
        }
    }

    /// Only look ahead for the active screen style and level. Queue order
    /// is render order, and a cancelled request has no open sender.
    fn prepare_downloads(&self, key: &Key) {
        let mut downloads = self.downloads.lock().unpoison();
        let (style, z, x, y) = key;
        if !split_screen(style).0 {
            *downloads = crate::orm_net::Lookahead::default();
            return;
        }
        let waiters = self.waiters.lock().unpoison();
        let queues = self.queues.lock().unpoison();
        let next = queues.main.iter().rev().filter_map(|k| {
            if k.1 != *z || k.0 != *style || waiters.get(k)?.iter().all(oneshot::Sender::is_closed)
            {
                return None;
            }
            Some(TileId {
                z: k.1,
                x: k.2,
                y: k.3,
            })
        });
        downloads.prepare(
            TileId {
                z: *z,
                x: *x,
                y: *y,
            },
            next,
        );
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Tells every worker to stop and waits up to `timeout` for them to end, so
    /// no renderer is still working when the process exits.
    fn stop_workers(&self, timeout: Duration) {
        {
            let _queues = self.queues.lock().unpoison();
            self.stopping.store(true, Ordering::SeqCst);
        }
        self.cv.notify_all();
        let running = self.running.lock().unpoison();
        let (running, wait) = self
            .stopped
            .wait_timeout_while(running, timeout, |running| *running > 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if wait.timed_out() {
            tracing::warn!(
                "{} ORM render workers were still busy at shutdown",
                *running
            );
        }
    }

    /// Counts a worker thread that ends, waking a waiting [`stop_workers`](Self::stop_workers).
    fn worker_ended(&self) {
        *self.running.lock().unpoison() -= 1;
        self.stopped.notify_all();
    }
}

/// State shared across the render workers, PNG encoders, the HTTP layer, and the
/// `OrmHandle`. `generation` is bumped on every base URL or option change so
/// workers can lazily rebuild their renderers and encoders can drop stale cache
/// inserts.
struct OrmShared {
    /// Base URL for online tile/glyph/sprite requests. Substituted into the
    /// embedded styles at load, so the default host or a self-hosted
    /// `OpenRailwayMap` serves them.
    base_url: RwLock<String>,
    /// Current ORM option state (the new `OpenRailwayMap` UI's `state` block), substituted
    /// into the embedded styles' `global-state` expressions at load. Changing an option
    /// updates this and bumps `generation` so workers rebuild their renderers.
    orm_state: RwLock<serde_json::Map<String, serde_json::Value>>,
    generation: AtomicU64,
    bound_port: AtomicU16,
    /// Why the render backend became unavailable after start-up: a worker
    /// enumerated a Vulkan device at preflight but then failed logical-device
    /// creation and exited. Surfaced to the UI via `orm_disabled_reason` so the
    /// overlay's absence is explained instead of silent.
    render_failure: Mutex<Option<String>>,
    /// Set once the first worker reports a render failure, so the error is logged
    /// (and captured by Sentry) a single time per process rather than once per
    /// worker per idle warm-up pass.
    render_failure_logged: AtomicBool,
    /// Renders slower than [`SLOW_RENDER_MS`] with no slow or failed tile download
    /// during them, and whether the sustained-slow signal has fired. A persistently
    /// slow renderer (often a software Vulkan fallback) is otherwise invisible: the
    /// overlay works, just slowly, so nothing crashes and nothing reaches Sentry.
    slow_render_count: AtomicU64,
    slow_render_reported: AtomicBool,
    /// First outstanding trim request after a burst, or the last renderer drop.
    trim_requested_at: Mutex<Option<Instant>>,
    /// Set once any renderer has been built. After that a failed build is GPU
    /// memory pressure, not an unusable GPU, so it never disables ORM.
    renderer_built: AtomicBool,
    /// When NIMBY Rails last used each link.
    nimby: NimbyActivity,
    /// Cache hits do not prove the server can supply fresh tiles.
    upstream_failing: AtomicBool,
    /// Whether the preview's window has focus. While it has, workers keep
    /// their renderers when idle and build one ahead of the first tile.
    preview_focused: AtomicBool,
}

impl OrmShared {
    /// Records why the render backend could not initialize and returns `true` the
    /// first time only, so the caller logs one Sentry-visible error and stays
    /// quiet after. One unusable GPU otherwise emits an event per worker per pass.
    fn note_render_failure(&self, error: &(dyn std::error::Error + 'static)) -> bool {
        let reason = if error.is::<StyleLoadError>() {
            format!("{error}; the OpenRailwayMap overlay can't render. This is a Turnout bug, please report it.")
        } else {
            format!(
                "GPU Vulkan device initialization failed ({error}); the OpenRailwayMap overlay can't render. Updating your graphics drivers usually fixes this."
            )
        };
        *self.render_failure.lock().unpoison() = Some(reason);
        !self.render_failure_logged.swap(true, Ordering::SeqCst)
    }

    /// Allow the renderer's threads time to finish freeing their allocations,
    /// even if a burst trim was already pending.
    fn request_trim(&self) {
        *self.trim_requested_at.lock().unpoison() = Some(Instant::now());
    }

    /// Coalesce bursts without moving the deadline while renders keep arriving.
    #[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
    fn request_burst_trim(&self, now: Instant) {
        self.trim_requested_at.lock().unpoison().get_or_insert(now);
    }

    /// Whether a trim requested at least [`TRIM_DELAY`] before `now` is due, clearing it.
    fn take_due_trim(&self, now: Instant) -> bool {
        let mut requested = self.trim_requested_at.lock().unpoison();
        let due = requested.is_some_and(|at| now.duration_since(at) >= TRIM_DELAY);
        if due {
            *requested = None;
        }
        due
    }

    fn render_failure(&self) -> Option<String> {
        self.render_failure.lock().unpoison().clone()
    }

    /// Counts a slow render and returns true exactly once, when slow renders first
    /// cross [`SLOW_RENDER_STREAK`] for this process, so the caller emits a single
    /// Sentry event (carrying the GPU scope tags) for a persistently slow install
    /// rather than staying silent or logging on every tile.
    fn note_slow_render(&self) -> bool {
        let n = self.slow_render_count.fetch_add(1, Ordering::Relaxed) + 1;
        n >= SLOW_RENDER_STREAK && !self.slow_render_reported.swap(true, Ordering::SeqCst)
    }
}

/// When NIMBY Rails last used one ORM link. NIMBY's tile URLs carry no `@1x`/`@2x`
/// suffix and the preview never fetches `TileJSON`, so neither counts the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkActivity {
    /// The style or legacy view in the link's path (`orm`, `speed`, ...).
    pub view: String,
    /// The link's canonical ORM options (`tracks=maxspeed`), as
    /// [`OrmHandle::tilejson_url`] writes them, or `None` for a link that follows
    /// the app's settings.
    pub query: Option<String>,
    /// When the link's `TileJSON` was last served.
    pub tilejson_at: Option<SystemTime>,
    /// When a tile request through the link last completed, including errors.
    pub tile_at: Option<SystemTime>,
    pub last_outcome: Option<Outcome>,
    pub failed_tiles: u32,
}

/// What NIMBY Rails fetched through a link.
#[derive(Clone, Copy)]
enum NimbyRequest {
    TileJson,
    Tile(Outcome),
}

/// When each link was last served to NIMBY Rails, keyed by style key.
#[derive(Clone, Copy, Default)]
struct LinkUse {
    tilejson_at: Option<SystemTime>,
    tile_at: Option<SystemTime>,
    last_outcome: Option<Outcome>,
    failed_tiles: u32,
}

struct NimbyActivity(Mutex<LruCache<Arc<str>, LinkUse>>);

impl NimbyActivity {
    fn new() -> Self {
        Self(server_core::lru_cache(NIMBY_LINKS_CAP))
    }

    fn record(&self, style: &Arc<str>, request: NimbyRequest, at: SystemTime) {
        let mut links = self.0.lock().unpoison();
        let link = links.get_or_insert_mut(Arc::clone(style), LinkUse::default);
        match request {
            NimbyRequest::TileJson => link.tilejson_at = Some(at),
            NimbyRequest::Tile(outcome) => {
                link.tile_at = Some(at);
                link.last_outcome = Some(outcome);
                if matches!(outcome, Outcome::Failed | Outcome::TimedOut) {
                    link.failed_tiles = link.failed_tiles.saturating_add(1);
                }
            }
        }
    }

    fn snapshot(&self) -> Vec<LinkActivity> {
        self.0
            .lock()
            .unpoison()
            .iter()
            .map(|(style, used)| {
                let (view, query) = split_style_key(style);
                LinkActivity {
                    view: view.to_owned(),
                    query: query.map(str::to_owned),
                    tilejson_at: used.tilejson_at,
                    tile_at: used.tile_at,
                    last_outcome: used.last_outcome,
                    failed_tiles: used.failed_tiles,
                }
            })
            .collect()
    }
}

/// A rendered tile on its way to a PNG encoder: its key, pixels, renderer
/// generation, and the timing so far.
type EncodeJob = (Key, RawImage, u64, RenderTiming);

/// What every render worker shares, and what the watchdog needs to start one.
struct WorkerCtx {
    dispatch: Arc<Dispatch>,
    cache: Arc<TileCache>,
    cache_path: PathBuf,
    encode_tx: std::sync::mpsc::SyncSender<EncodeJob>,
    shared: Arc<OrmShared>,
    parent_cache: Arc<ParentCache>,
    watch: Arc<RenderWatch<Key>>,
}

struct OrmTileState {
    cache: Arc<TileCache>,
    dispatch: Arc<Dispatch>,
    shared: Arc<OrmShared>,
    watch: Arc<RenderWatch<Key>>,
    basemap: Arc<BaseMapTiles>,
    /// Number of render workers; the prefetch/wake heuristics in `serve_tile`
    /// scale their thresholds off it.
    worker_count: usize,
}

pub struct OrmHandle {
    shutdown_tx: watch::Sender<bool>,
    http_stopped: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    shared: Arc<OrmShared>,
    cache: Arc<TileCache>,
    dispatch: Arc<Dispatch>,
    basemap: Arc<BaseMapTiles>,
}

/// Stops the render workers along with the HTTP server.
impl Drop for OrmHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl OrmHandle {
    /// Stop accepting requests before shutting down the render workers. The
    /// HTTP runtime is independent of the backend runtime and can outlive it.
    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
        self.dispatch.stop_workers(WORKER_STOP_TIMEOUT);
        self.basemap.stop();
        if let Some(stopped) = self.http_stopped.lock().unpoison().take()
            && let Err(error) = stopped.recv_timeout(HTTP_STOP_TIMEOUT)
        {
            tracing::warn!("waiting for the ORM HTTP server to stop: {error}");
        }
    }

    /// Why the render backend disabled itself after a runtime warm-up failure, or
    /// `None` while rendering works. Distinct from the preflight reason in
    /// [`OrmAvailability`]: this covers a device that passed preflight enumeration
    /// but then failed logical-device creation inside a worker.
    #[must_use]
    pub fn render_failure(&self) -> Option<String> {
        self.shared.render_failure()
    }

    /// Points rendering at a different ORM base URL. The URL is published first
    /// so any worker that observes the new generation rebuilds against it, then
    /// the render generation is bumped, and only then is the tile cache cleared.
    /// Clearing after the bump guarantees an in-flight encode tagged with the old
    /// generation cannot re-populate the cache with a stale tile (the encoder drops
    /// such inserts). A no-op when the URL is unchanged.
    pub fn set_base_url(&self, base: String) {
        {
            let mut current = self.shared.base_url.write().unpoison();
            if *current == base {
                return;
            }
            *current = base;
        }
        // Bump before clearing so the pair is serialized against the encoder's
        // compare-then-insert (which loads the generation under its stripe lock):
        // an in-flight encode either inserts before this clear reaches its stripe
        // (and is then wiped) or observes the new generation and skips.
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.upstream_failing.store(false, Ordering::Relaxed);
        self.cache.clear();
    }

    /// Sets ORM display options (`state` keys the new `OpenRailwayMap` UI exposes:
    /// `signals`, `pois`, `platforms`, lifecycle filters, ...). Like `set_base_url`,
    /// bumps the render generation and clears the tile cache so tiles rendered with
    /// the previous values are dropped, once for all of `options`: a preset sets up
    /// to 9 options, and each bump rebuilds every renderer. A no-op when no value
    /// changes.
    pub fn set_orm_options(&self, options: serde_json::Map<String, serde_json::Value>) {
        {
            let mut state = self.shared.orm_state.write().unpoison();
            let mut changed = false;
            for (key, value) in options {
                if state.get(&key) != Some(&value) {
                    state.insert(key, value);
                    changed = true;
                }
            }
            if !changed {
                return;
            }
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.cache.clear();
    }

    /// The current ORM option state, for the UI to render its controls from.
    #[must_use]
    pub fn orm_options(&self) -> serde_json::Map<String, serde_json::Value> {
        self.shared.orm_state.read().unpoison().clone()
    }

    /// Tells the render workers whether the preview's window has focus. With
    /// focus they keep their renderers through idle spells and an idle worker
    /// builds one at once, so the preview's next tiles skip the style load.
    pub fn set_preview_focused(&self, focused: bool) {
        let was = self.shared.preview_focused.swap(focused, Ordering::SeqCst);
        if focused && !was {
            // Under the queue lock, so a worker between its check and its wait
            // can't miss the wake-up.
            let _queues = self.dispatch.queues.lock().unpoison();
            self.dispatch.cv.notify_all();
        }
    }

    pub(crate) fn upstream_failing(&self) -> bool {
        self.shared.upstream_failing.load(Ordering::Relaxed)
    }

    /// Clipboard previews also fetch `TileJSON`. Only a tile request identifies a game link.
    #[must_use]
    pub fn nimby_activity(&self) -> Vec<LinkActivity> {
        self.shared
            .nimby
            .snapshot()
            .into_iter()
            .filter(|link| link.tile_at.is_some())
            .collect()
    }
}

/// Whether ORM tile rendering started, and if not, why — so the UI can tell the
/// user the rail overlay is unavailable (e.g. no working Vulkan runtime) instead
/// of it silently never appearing.
#[derive(Default)]
pub struct OrmAvailability(std::sync::Mutex<Option<String>>);

impl OrmAvailability {
    pub fn set_disabled(&self, reason: String) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason);
    }

    pub fn reason(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// The reason ORM rendering is disabled, or `None` when it is running.
pub fn disabled_reason(
    availability: Option<&OrmAvailability>,
    handle: Option<&OrmHandle>,
) -> Option<String> {
    // The preflight reason (set before the handle exists) takes precedence; fall
    // back to a runtime warm-up failure recorded on the handle's shared state.
    availability
        .and_then(OrmAvailability::reason)
        .or_else(|| handle.and_then(OrmHandle::render_failure))
}

/// The ORM base URL to render from: `base` trimmed and without a trailing
/// slash, so callers can append `/path`, or [`DEFAULT_ORM_BASE`] when unset.
#[must_use]
pub fn resolve_base(base: Option<&str>) -> String {
    let raw = base
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ORM_BASE);
    raw.trim_end_matches('/').to_string()
}

pub fn start_blocking() -> Result<OrmHandle, Box<dyn std::error::Error + Send + Sync>> {
    // mbgl's Vulkan backend crashes the whole process (an uncatchable C++ access
    // violation in `vk::DispatchLoaderDynamic::init`) when the Vulkan loader is
    // missing/broken or no Vulkan device exists. Predict both failures safely and
    // bail out so the app runs without ORM rendering instead of crashing a worker:
    //   1. Replicate mbgl's exact loader load and check it exposes the entry point.
    //   2. Confirm wgpu can enumerate a Vulkan adapter (a usable device).
    let loader = crate::vulkan::probe_loader();
    if !loader.usable() {
        return Err(format!(
            "Vulkan loader {} ({}); the OpenRailwayMap overlay can't render. Updating your graphics drivers usually fixes this.",
            loader.tag(),
            loader.path.as_deref().unwrap_or("no path")
        )
        .into());
    }
    if !crate::gpu::render_backend_available() {
        return Err("no working Vulkan GPU found (device creation failed); the OpenRailwayMap overlay can't render. Updating your graphics drivers usually fixes this.".into());
    }

    let dispatch = Arc::new(Dispatch::new());

    let cache_dir = dirs_next::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("turnout")
        .join("orm_cache");
    let _ = std::fs::create_dir_all(&cache_dir);

    let shared = Arc::new(OrmShared {
        base_url: RwLock::new(DEFAULT_ORM_BASE.to_string()),
        orm_state: RwLock::new(embedded_default_state()),
        generation: AtomicU64::new(0),
        bound_port: AtomicU16::new(0),
        render_failure: Mutex::new(None),
        render_failure_logged: AtomicBool::new(false),
        slow_render_count: AtomicU64::new(0),
        slow_render_reported: AtomicBool::new(false),
        renderer_built: AtomicBool::new(false),
        trim_requested_at: Mutex::new(None),
        nimby: NimbyActivity::new(),
        upstream_failing: AtomicBool::new(false),
        preview_focused: AtomicBool::new(false),
    });

    let shared_cache_path = cache_dir.join("shared.db");
    enable_wal(&shared_cache_path);
    let basemap_cache_path = cache_dir.join("basemap.db");
    enable_wal(&basemap_cache_path);
    let basemap = BaseMapTiles::new(basemap_cache_path);

    // The runtime serves HTTP and hosts the shared network file source the render
    // workers' mbgl instances fetch through, so it must exist — and the source must
    // be registered — before the first worker can build a renderer.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(HTTP_WORKER_THREADS)
        .enable_all()
        .build()?;
    // Bind before any worker starts, so a taken port fails start-up with its
    // reason instead of leaving renderers that nothing can reach.
    let listener = rt.block_on(server_core::bind_with_retry(PREFERRED_PORT))?;
    shared.bound_port.store(PREFERRED_PORT, Ordering::SeqCst);
    tracing::info!(
        "tile renderer at http://127.0.0.1:{PREFERRED_PORT}/{{style}}/{{z}}/{{y}}/{{x}}.png"
    );
    if let Err(e) = crate::orm_net::register(rt.handle().clone(), Arc::clone(&dispatch.downloads)) {
        tracing::warn!("shared network source unavailable ({e}); using mbgl default");
    }

    let cache: Arc<TileCache> = Arc::new(png_cache());

    // Shared across all workers so a sibling rendered by any worker reuses the
    // parent instead of re-rendering it. Generation-tagged entries make clearing
    // on a base URL or option change unnecessary: stale parents miss and re-render.
    let parent_cache: Arc<ParentCache> = Arc::new(Mutex::new(LruCache::new(
        NonZeroUsize::new(PARENT_CACHE_CAPACITY).expect("nonzero"),
    )));

    let cores = std::thread::available_parallelism().map_or(8, std::num::NonZero::get);
    let worker_count = WORKER_COUNT;
    let encoder_count = (cores / 4).clamp(ENCODER_COUNT_MIN, ENCODER_COUNT_MAX);

    let (encode_tx, encode_rx) = encode_channel();
    let encode_rx = Arc::new(Mutex::new(encode_rx));

    for _ in 0..encoder_count {
        let rx = Arc::clone(&encode_rx);
        let cache = Arc::clone(&cache);
        let dispatch = Arc::clone(&dispatch);
        let shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("orm-encode".into())
            .spawn(move || loop {
                let (key, raw, generation, mut timing) = {
                    let rx = rx.lock().unpoison();
                    match rx.recv() {
                        Ok(item) => item,
                        Err(_) => return,
                    }
                };

                timing.encode_start = SystemTime::now();
                let outcome = if let Some(png) = encode_png(&raw) {
                    timing.encode_end = SystemTime::now();
                    TileResult::Png(Bytes::from(png), Some(timing))
                } else {
                    TileResult::Failed
                };

                // Lock order: waiters → cache stripe (matches serve_tile double-check order).
                let mut waiters = dispatch.waiters.lock().unpoison();
                // Insert only if the render's generation still matches, evaluated
                // under the stripe lock so a concurrent base URL or option change
                // (which bumps the generation then clears every stripe) can't let a
                // stale tile survive the clear.
                if let TileResult::Png(ref png, _) = outcome {
                    cache.put_if(key.clone(), png.clone(), || {
                        generation == shared.generation.load(Ordering::SeqCst)
                    });
                }
                let senders = waiters.remove(&key);
                drop(waiters);

                if let Some(senders) = senders {
                    for tx in senders {
                        let _ = tx.send(outcome.clone());
                    }
                }
            })?;
    }

    let watch = Arc::new(RenderWatch::new(worker_count));
    let ctx = Arc::new(WorkerCtx {
        dispatch: Arc::clone(&dispatch),
        cache: Arc::clone(&cache),
        cache_path: shared_cache_path,
        encode_tx,
        shared: Arc::clone(&shared),
        parent_cache,
        watch: Arc::clone(&watch),
    });
    for i in 0..worker_count {
        spawn_render_worker(i, Arc::clone(&ctx))?;
    }
    std::thread::Builder::new()
        .name("orm-watchdog".into())
        .spawn(move || run_watchdog(&ctx))?;

    let state = Arc::new(OrmTileState {
        cache: Arc::clone(&cache),
        dispatch: Arc::clone(&dispatch),
        shared: Arc::clone(&shared),
        watch,
        basemap: Arc::clone(&basemap),
        worker_count,
    });

    Ok(start_http(rt, listener, &state)?)
}

fn start_http(
    rt: tokio::runtime::Runtime,
    listener: tokio::net::TcpListener,
    state: &Arc<OrmTileState>,
) -> std::io::Result<OrmHandle> {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (done, stopped) = std::sync::mpsc::channel();
    let server = Arc::clone(state);
    std::thread::Builder::new()
        .name("orm-http".into())
        .spawn(move || {
            rt.block_on(run_server(listener, server, shutdown_rx));
            let _ = done.send(());
        })?;

    Ok(OrmHandle {
        shutdown_tx,
        http_stopped: Mutex::new(Some(stopped)),
        shared: Arc::clone(&state.shared),
        cache: Arc::clone(&state.cache),
        dispatch: Arc::clone(&state.dispatch),
        basemap: Arc::clone(&state.basemap),
    })
}

/// Starts render worker `i`, restarting it after a panic up to [`MAX_WORKER_RESTARTS`] times.
fn spawn_render_worker(i: usize, ctx: Arc<WorkerCtx>) -> std::io::Result<()> {
    *ctx.dispatch.running.lock().unpoison() += 1;
    let dispatch = Arc::clone(&ctx.dispatch);
    let spawned = std::thread::Builder::new()
        .name(format!("orm-render-{i}"))
        .spawn(move || {
            let slot = ctx.watch.register(i);
            let mut restarts = 0u32;
            loop {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render_worker_inner(i, &ctx, &slot);
                }));
                match result {
                    // Clean exit: the renderer is disabled, the server is
                    // stopping, or the watchdog replaced this worker while its
                    // render hung.
                    Ok(()) => {
                        tracing::debug!("worker {i} exited cleanly");
                        break;
                    }
                    Err(e) => {
                        let msg = extract_panic_message(&e);
                        restarts += 1;
                        if restarts > MAX_WORKER_RESTARTS {
                            // A worker that keeps panicking would otherwise spin
                            // forever burning CPU; give up and let it stay down.
                            // This is a distinct, terminal condition (the renderer
                            // permanently loses a worker) rather than the panic
                            // itself, so surface it as its own Sentry issue.
                            tracing::error!("worker {i} panicked {restarts}× (last: {msg}); giving up");
                            break;
                        }
                        // The process-global sentry panic hook already captured
                        // this panic with a backtrace before catch_unwind returned
                        // Err (catch_unwind doesn't suppress the hook). Log at warn
                        // so it lands as a breadcrumb, not a second, backtrace-less
                        // duplicate issue.
                        tracing::warn!("worker {i} panicked: {msg} — restarting ({restarts}/{MAX_WORKER_RESTARTS})");
                        std::thread::sleep(std::time::Duration::from_secs(WORKER_RESTART_DELAY_SECS));
                    }
                }
            }
            ctx.dispatch.worker_ended();
        });
    if spawned.is_err() {
        dispatch.worker_ended();
    }
    spawned.map(|_| ())
}

/// Replaces render workers whose render never returns (see `orm_watchdog`). A hung
/// thread can't be stopped, so it stays blocked and a new worker takes its place.
fn run_watchdog(ctx: &Arc<WorkerCtx>) {
    let mut reported = false;
    loop {
        std::thread::sleep(WATCHDOG_INTERVAL);
        if ctx.dispatch.is_stopping() {
            return;
        }
        if ctx.shared.take_due_trim(Instant::now()) {
            release_freed_memory();
        }
        let generation = ctx.shared.generation.load(Ordering::SeqCst);
        for hung in ctx.watch.take_hung(Instant::now(), generation) {
            fail_waiters(&ctx.dispatch, &hung.key);
            let (style, z, x, y) = &hung.key;
            crate::telemetry::record_hung_render(tile_label(style, *z).view, *z);
            let replacement = ctx.watch.replacement_id();
            let action = replacement.map_or_else(
                || "the replacement limit is reached, so the renderer runs a worker short".to_owned(),
                |id| format!("starting worker {id}"),
            );
            let message = format!(
                "ORM render hung: worker {} tile '{style}' z{z} x={x} y={y} ran {}s; failing the tile, {action}",
                hung.worker,
                hung.elapsed.as_secs()
            );
            // One Sentry event per process; later hangs are breadcrumbs.
            if reported {
                tracing::warn!("{message}");
            } else {
                tracing::error!("{message}");
                reported = true;
            }
            if let Some(id) = replacement
                && let Err(e) = spawn_render_worker(id, Arc::clone(ctx))
            {
                tracing::error!("could not start replacement ORM worker {id}: {e}");
            }
        }
    }
}

async fn run_server(
    listener: tokio::net::TcpListener,
    state: Arc<OrmTileState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let router = Router::new()
        .route("/tilejson.json", get(serve_tilejson))
        .route("/{style}/tilejson.json", get(serve_style_tilejson))
        .route("/{style}/{z}/{y}/{x_png}", get(serve_tile))
        .route("/basemap/{theme}/{z}/{y}/{x_png}", get(serve_basemap))
        .layer(CorsLayer::permissive())
        .with_state(state);

    axum::serve(listener, router)
        .with_graceful_shutdown(async move { let _ = shutdown_rx.changed().await; })
        .await
        .ok();
}

/// Switches the shared mbgl ambient cache to WAL so the render workers'
/// concurrent reads and writes don't serialize on a rollback journal. WAL is a
/// persistent, file-level sqlite property; setting it once before any renderer
/// opens the database covers every worker. Purely an optimization — on failure
/// the cache still works in its default journal mode.
fn enable_wal(path: &std::path::Path) {
    let mode: Result<String, _> = rusqlite::Connection::open(path)
        .and_then(|conn| conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0)));
    match mode {
        Ok(mode) if mode.eq_ignore_ascii_case("wal") => {}
        Ok(mode) => tracing::warn!("ambient cache journal_mode is '{mode}', not WAL"),
        Err(e) => tracing::warn!("could not enable WAL on ambient cache: {e}"),
    }
}

type RendererResult = Result<StyleRenderer, Box<dyn std::error::Error + Send + Sync>>;

/// A bundled style that failed to parse or load. Unlike a renderer that can't
/// start, it says nothing about the user's GPU.
#[derive(Debug)]
struct StyleLoadError(String);

impl std::fmt::Display for StyleLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StyleLoadError {}

type TileRenderer = maplibre_native::ImageRenderer<maplibre_native::Tile>;

/// A worker's renderer. It loads the style once, with each
/// option gate as a `global-state` visibility expression, and serves every style
/// key (views, URL options, screen tiles) by switching its `global-state` to the
/// key's options. A hidden layer costs a render nothing. A switch can move a
/// symbol by a pixel or change how two overlapping icons stack, against a renderer
/// built for the key's options; lines and fills draw the same (`orm-bench
/// visibility`).
struct StyleRenderer {
    renderer: TileRenderer,
    /// The style key whose options the renderer has, and their values.
    key: Option<Arc<str>>,
    state: serde_json::Map<String, serde_json::Value>,
}

impl Drop for StyleRenderer {
    fn drop(&mut self) {
        crate::telemetry::renderer_dropped();
    }
}

impl StyleRenderer {
    /// Switches to `style`'s options, pushing only the values that change. A
    /// generation bump, which any option change causes, rebuilds the renderer, so
    /// within one a style key always means the same options.
    fn switch_to(&mut self, style: &Arc<str>, shared: &OrmShared) {
        if self.key.as_ref() == Some(style) {
            return;
        }
        let state = render_state(&shared.orm_state.read().unpoison(), style);
        apply_global_state(
            &mut self.renderer,
            state.iter().filter(|(key, value)| self.state.get(*key) != Some(*value)),
        );
        self.state = state;
        self.key = Some(Arc::clone(style));
    }
}

/// The option values a style key renders with: its [`view_state`], with a screen
/// tile's NIMBY scale at [`NIMBY_SCALE_SCREEN`].
fn render_state(
    shared: &serde_json::Map<String, serde_json::Value>,
    style: &str,
) -> serde_json::Map<String, serde_json::Value> {
    let (screen, style) = split_screen(style);
    let mut state = view_state(shared, style);
    if screen {
        state.insert(NIMBY_SCALE_KEY.to_owned(), serde_json::Value::from(NIMBY_SCALE_SCREEN));
    }
    state
}

fn build_renderer(cache_path: &std::path::Path, shared: &OrmShared) -> RendererResult {
    use maplibre_native::{ImageRendererBuilder, ResourceOptions};
    use std::num::NonZeroU32;

    let style = STYLES[0].0;
    let tile_size = NonZeroU32::new(TILE_SIZE).expect("nonzero");
    let resource_opts = ResourceOptions::default()
        .with_cache_path(cache_path.to_path_buf())
        .with_maximum_cache_size(MBGL_CACHE_BYTES);
    // The graphics backend can fail to initialize (no working Vulkan runtime / no
    // GPU); it now returns an error instead of crashing the process.
    let mut r = ImageRendererBuilder::new()
        .with_size(tile_size, tile_size)
        .with_pixel_ratio(PIXEL_RATIO)
        .with_resource_options(resource_opts)
        .build_tile_renderer()?;
    let source = turnout_core::orm_style::gates_to_visibility(&resolve_style_source(style, shared));
    // global-state can only be set once the style has finished loading (mbgl throws
    // otherwise), so wait for the load before the first switch pushes options in.
    r.load_style_from_json_str(source)
        .wait()
        .map_err(|e| StyleLoadError(format!("ORM style '{style}' failed to load: {e}")))?;
    crate::telemetry::renderer_built();
    Ok(StyleRenderer { renderer: r, key: None, state: serde_json::Map::new() })
}

/// The option defaults the embedded `orm` style declares, where the UI starts.
fn embedded_default_state() -> serde_json::Map<String, serde_json::Value> {
    turnout_core::orm_style::default_state(STYLES[0].1).unwrap_or_else(|e| {
        tracing::error!("could not read the ORM style's option defaults: {e}");
        serde_json::Map::new()
    })
}

/// Pushes ORM option values ([`render_state`]) into a renderer's style as native
/// `global-state`, which its layer visibility, paint properties and the Levels
/// filter read. maplibre-native evaluates these directly (core #4516), so no
/// expression rewriting is needed.
fn apply_global_state<'a>(
    renderer: &mut TileRenderer,
    state: impl IntoIterator<Item = (&'a String, &'a serde_json::Value)>,
) {
    use maplibre_native::GlobalStateValue;
    let mut style = renderer.style();
    for (key, value) in state {
        let resolved = match value {
            serde_json::Value::String(s) => GlobalStateValue::String(s.clone()),
            serde_json::Value::Bool(b) => GlobalStateValue::Bool(*b),
            serde_json::Value::Number(n) => GlobalStateValue::Number(n.as_f64().unwrap_or(0.0)),
            serde_json::Value::Null => GlobalStateValue::Null,
            serde_json::Value::Array(items) => GlobalStateValue::StringList(
                items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            ),
            // ORM options are never object-valued.
            serde_json::Value::Object(_) => continue,
        };
        style.set_global_state(key, resolved);
    }
}

/// Returns the style JSON to load: the embedded style, rewritten to the configured
/// base URL so a self-hosted ORM replaces the default host.
fn resolve_style_source(style: &str, shared: &OrmShared) -> String {
    let base = shared.base_url.read().unpoison();
    // Keep the style's `global-state` expressions intact; they are applied to the
    // renderer natively via `apply_global_state` rather than rewritten here.
    rebase_style(style_json(style), &base)
}

/// Rewrites an embedded style for runtime use: glyphs move to
/// [`GLYPHS_URL`](crate::orm_glyphs::GLYPHS_URL) on orm.sorlie.io (upstream dropped the
/// glyph-PBF endpoint, and `orm_net` serves the bundled ranges from the app), while
/// tiles and sprites move from the style's baked-in [`STYLE_SOURCE_BASE`] host to the
/// configured `base`. The glyph rewrite runs first so the host swap never touches it.
///
fn rebase_style(json: &str, base: &str) -> String {
    let source = STYLE_SOURCE_BASE;
    let glyph_rewritten = json.replace(
        &format!("{source}/font/{{fontstack}}/{{range}}.pbf"),
        crate::orm_glyphs::GLYPHS_URL,
    );
    if base == source {
        glyph_rewritten
    } else {
        glyph_rewritten.replace(source, base)
    }
}

/// Blocks until a key is available, returning `(key, is_prefetch)`. Real requests
/// (`main`) take priority over speculative prefetches. Returns
/// [`Popped::Warm`] when `warm` holds with no key queued, and
/// [`Popped::Stopping`] once the server is stopping.
fn pop_key_blocking(dispatch: &Dispatch, warm: impl Fn() -> bool) -> Popped {
    let mut q = dispatch.queues.lock().unpoison();
    loop {
        if dispatch.is_stopping() {
            return Popped::Stopping;
        }
        if let Some(k) = q.main.pop_back() {
            return Popped::Key(k, false);
        }
        if let Some(k) = q.prefetch.pop_back() {
            return Popped::Key(k, true);
        }
        if warm() {
            return Popped::Warm;
        }
        q = dispatch.cv.wait(q).unpoison();
    }
}

/// How a wait for a key ended.
enum Popped {
    Key(Key, bool),
    TimedOut,
    /// The preview's window took focus: build the renderer before its tiles.
    Warm,
    Stopping,
}

/// As [`pop_key_blocking`], waiting at most `timeout`.
fn pop_key_timeout(dispatch: &Dispatch, timeout: Duration) -> Popped {
    let deadline = Instant::now() + timeout;
    let mut q = dispatch.queues.lock().unpoison();
    loop {
        if dispatch.is_stopping() {
            return Popped::Stopping;
        }
        if let Some(k) = q.main.pop_back() {
            return Popped::Key(k, false);
        }
        if let Some(k) = q.prefetch.pop_back() {
            return Popped::Key(k, true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Popped::TimedOut;
        }
        q = dispatch
            .cv
            .wait_timeout(q, left)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}

/// Waits for the next key. A worker holding a renderer waits up to
/// [`RENDERER_IDLE`], then drops it and stops keeping one warm, unless the
/// preview's window has focus, where the next tile is likely. A worker without
/// one returns [`Popped::Warm`] when the window has focus and `may_warm`.
/// Never returns [`Popped::TimedOut`].
fn wait_for_key(
    id: usize,
    dispatch: &Dispatch,
    renderer: &mut Option<StyleRenderer>,
    keep_warm: &mut bool,
    shared: &OrmShared,
    may_warm: bool,
) -> Popped {
    while renderer.is_some() {
        match pop_key_timeout(dispatch, RENDERER_IDLE) {
            Popped::TimedOut if shared.preview_focused.load(Ordering::SeqCst) => {}
            Popped::TimedOut => {
                tracing::debug!(
                    "worker {id} idle for {}s, dropping its renderer",
                    RENDERER_IDLE.as_secs()
                );
                drop_renderer(renderer, shared);
                *keep_warm = false;
            }
            popped => return popped,
        }
    }
    pop_key_blocking(dispatch, || {
        may_warm && shared.preview_focused.load(Ordering::SeqCst)
    })
}

/// Non-blocking variant of `pop_key_blocking`: returns `None` when both queues are
/// empty so the caller can do idle work (style warming) before parking.
fn try_pop_key(dispatch: &Dispatch) -> Option<(Key, bool)> {
    let mut q = dispatch.queues.lock().unpoison();
    if let Some(k) = q.main.pop_back() {
        return Some((k, false));
    }
    q.prefetch.pop_back().map(|k| (k, true))
}

/// Queues the 8 tiles surrounding `key` for speculative rendering, skipping any
/// already cached, already awaited, or already queued. Prefetch entries carry no
/// waiters; they only warm the cache so a subsequent pan resolves from it. Bounded
/// to `PREFETCH_QUEUE_CAP`. Returns how many keys were enqueued.
fn enqueue_prefetch_ring(q: &mut Queues, waiters: &Waiters, cache: &TileCache, key: &Key) -> usize {
    let (style, z, x, y) = (&key.0, key.1, key.2, key.3);
    let max = i64::from(1u32 << z);
    let mut added = 0;
    for dy in -1i64..=1 {
        for dx in -1i64..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let (nx, ny) = (i64::from(x) + dx, i64::from(y) + dy);
            if nx < 0 || ny < 0 || nx >= max || ny >= max {
                continue;
            }
            let nkey: Key = (Arc::clone(style), z, nx as u32, ny as u32);
            if cache.contains(&nkey) || waiters.contains_key(&nkey) || q.prefetch.contains(&nkey) {
                continue;
            }
            q.prefetch.push_back(nkey);
            added += 1;
        }
    }
    while q.prefetch.len() > PREFETCH_QUEUE_CAP {
        q.prefetch.pop_front();
    }
    added
}

/// Drops queued prefetch entries whose style or zoom no longer matches the current
/// request. During a zoom animation the previous zoom's ring is dead weight.
fn drop_stale_prefetch(q: &mut Queues, style: &Arc<str>, z: u8) {
    q.prefetch.retain(|(pstyle, pz, ..)| pstyle == style && *pz == z);
}

fn fail_waiters(dispatch: &Dispatch, key: &Key) {
    let senders = dispatch.waiters.lock().unpoison().remove(key);
    if let Some(senders) = senders {
        for tx in senders {
            let _ = tx.send(TileResult::Failed);
        }
    }
}

/// Drops the renderer when a generation bump (a base URL or option change) is
/// observed, so it rebuilds against the current style source.
fn refresh_generation(
    renderer: &mut Option<StyleRenderer>,
    shared: &OrmShared,
    current_gen: &mut u64,
) {
    let generation = shared.generation.load(Ordering::SeqCst);
    if generation != *current_gen {
        drop_renderer(renderer, shared);
        *current_gen = generation;
    }
}

/// Drops the renderer, and has the watchdog return its memory to the OS.
fn drop_renderer(renderer: &mut Option<StyleRenderer>, shared: &OrmShared) {
    if renderer.take().is_some() {
        shared.request_trim();
    }
}

/// Returns freed heap pages to the OS. glibc otherwise keeps them
/// resident: a few renderer rebuilds left 2 to 8 GB of freed heap in RSS.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: malloc_trim takes no pointers; it only returns free heap pages.
        unsafe {
            malloc_trim(0);
        }
    }
}

/// What a worker does after building a renderer failed.
#[derive(Debug, PartialEq)]
enum BuildFailure {
    /// Fail this tile and keep serving: the GPU has worked, it is short of memory.
    FailTile,
    /// No renderer was ever built: the GPU can't render, so ORM is disabled.
    Disable,
}

fn on_build_failure(ever_built: bool) -> BuildFailure {
    if ever_built {
        BuildFailure::FailTile
    } else {
        BuildFailure::Disable
    }
}

/// Builds a worker's renderer, saying what to do about a failed build.
fn build(
    cache_path: &std::path::Path,
    shared: &OrmShared,
) -> Result<StyleRenderer, (BuildFailure, Box<dyn std::error::Error + Send + Sync>)> {
    match build_renderer(cache_path, shared) {
        Ok(r) => {
            shared.renderer_built.store(true, Ordering::SeqCst);
            Ok(r)
        }
        Err(e) => Err((on_build_failure(shared.renderer_built.load(Ordering::SeqCst)), e)),
    }
}

/// Records and logs a renderer build failure that disables ORM.
fn note_disabled(id: usize, shared: &OrmShared, e: &(dyn std::error::Error + Send + Sync + 'static)) {
    if shared.note_render_failure(e) {
        tracing::error!("worker {id}: ORM renderer init failed, disabling: {e}");
    } else {
        tracing::debug!("worker {id}: ORM renderer init failed (already reported): {e}");
    }
}

/// Builds the renderer if it isn't built. `Ok(true)` built it, `Ok(false)` it was
/// built; `Err` carries what the worker does about a failed build.
fn warm_renderer(
    renderer: &mut Option<StyleRenderer>,
    cache_path: &std::path::Path,
    shared: &OrmShared,
) -> Result<bool, (BuildFailure, Box<dyn std::error::Error + Send + Sync>)> {
    if renderer.is_some() {
        return Ok(false);
    }
    *renderer = Some(build(cache_path, shared)?);
    Ok(true)
}

fn render_worker_inner(id: usize, ctx: &WorkerCtx, slot: &WorkerSlot<Key>) {
    let WorkerCtx { dispatch, cache, cache_path, encode_tx, shared, parent_cache, watch } = ctx;
    tracing::debug!("worker {id} starting");

    let mut renderer: Option<StyleRenderer> = None;
    // Keep a renderer built while idle: from the start, and again from the next
    // tile after an idle drop.
    let mut keep_warm = true;
    let mut render_count: u64 = 0;
    let mut current_gen = shared.generation.load(Ordering::SeqCst);
    let mut failed_recently: LruCache<Key, ()> =
        LruCache::new(NonZeroUsize::new(FAILED_KEY_MEMORY).expect("nonzero"));

    loop {
        if dispatch.is_stopping() {
            return;
        }
        // When both queues are empty, build the renderer if it should be warm,
        // then re-check so a real request never waits behind a style build.
        let next = if let Some((k, is_prefetch)) = try_pop_key(dispatch) {
            Popped::Key(k, is_prefetch)
        } else {
            // A pan can leave only disconnected requests in the queue.
            *dispatch.downloads.lock().unpoison() = crate::orm_net::Lookahead::default();
            refresh_generation(&mut renderer, shared, &mut current_gen);
            let warmed = if keep_warm {
                warm_renderer(&mut renderer, cache_path, shared)
            } else {
                Ok(false)
            };
            match warmed {
                Ok(true) => continue,
                Ok(false) => {
                    wait_for_key(id, dispatch, &mut renderer, &mut keep_warm, shared, true)
                }
                // Short of GPU memory: skip warming and serve requests as they come.
                Err((BuildFailure::FailTile, e)) => {
                    tracing::debug!("worker {id}: warm-up build failed, waiting for requests: {e}");
                    wait_for_key(id, dispatch, &mut renderer, &mut keep_warm, shared, false)
                }
                Err((BuildFailure::Disable, e)) => {
                    // The graphics backend can't initialize; ORM can't render.
                    // Record why so the UI can tell the user, exit cleanly (no
                    // crash, no restart spin — catch_unwind treats a normal return
                    // as shutdown), and log the error only for the first worker so
                    // one unusable GPU doesn't flood Sentry with an event each.
                    note_disabled(id, shared, &*e);
                    return;
                }
            }
        };
        let (key, is_prefetch) = match next {
            Popped::Key(key, is_prefetch) => (key, is_prefetch),
            Popped::Warm => {
                keep_warm = true;
                continue;
            }
            Popped::TimedOut | Popped::Stopping => return,
        };
        keep_warm = true;
        let style = Arc::clone(&key.0);
        let (z, x, y) = (key.1, key.2, key.3);

        // A base URL or option change bumps the generation; drop the renderer so
        // it rebuilds lazily against the current style source.
        refresh_generation(&mut renderer, shared, &mut current_gen);

        // Already rendered (a duplicate queue entry, or produced by another worker /
        // an earlier prefetch): serve any waiters from cache and move on.
        if let Some(png) = cache.get(&key) {
            let senders = dispatch.waiters.lock().unpoison().remove(&key);
            if let Some(senders) = senders {
                for tx in senders {
                    let _ = tx.send(TileResult::Png(png.clone(), None));
                }
            }
            continue;
        }

        // A real request whose clients have all disconnected is skipped. Prefetch
        // keys have no waiters and are rendered speculatively.
        if !is_prefetch {
            let mut waiters = dispatch.waiters.lock().unpoison();
            match waiters.get(&key) {
                None => continue,
                Some(senders) if senders.iter().all(oneshot::Sender::is_closed) => {
                    waiters.remove(&key);
                    continue;
                }
                Some(_) => {}
            }
        }

        let (render_z, render_x, render_y) = parent_coords(z, x, y);
        let render_key: Key = (Arc::clone(&style), render_z, render_x, render_y);
        // A tile whose render hung would hang this worker too.
        if watch.is_quarantined(&render_key, current_gen, Instant::now()) {
            fail_waiters(dispatch, &key);
            continue;
        }

        if renderer.is_none() {
            tracing::debug!("worker {id} loading its renderer");
            match build(cache_path, shared) {
                Ok(r) => {
                    renderer = Some(r);
                    tracing::debug!("worker {id} renderer loaded");
                }
                Err((BuildFailure::Disable, e)) => {
                    note_disabled(id, shared, &*e);
                    return;
                }
                Err((_, e)) => {
                    // The GPU has rendered before and is short of memory now: fail
                    // this tile, keep the worker, and let pressure ease first.
                    tracing::warn!("worker {id}: renderer failed to build, failing tile '{style}': {e}");
                    fail_waiters(dispatch, &key);
                    std::thread::sleep(RENDERER_RETRY_DELAY);
                    continue;
                }
            }
        }

        let is_overzoom = z > MAX_NATIVE_ZOOM;

        // Overzoom siblings share one z19 parent render. Reuse a cached parent from
        // the current generation instead of re-rendering it for every child; a
        // stale-generation entry is ignored so it can't crop into a stale tile.
        let cached_parent = if is_overzoom {
            let key = (Arc::clone(&style), render_x, render_y);
            parent_cache
                .lock()
                .unpoison()
                .get(&key)
                .and_then(|(entry_gen, img)| (*entry_gen == current_gen).then(|| Arc::clone(img)))
        } else {
            None
        };

        let start = Instant::now();
        let render_start = SystemTime::now();
        let fetches_before = crate::telemetry::fetch_stats();
        let parent_reuse = cached_parent.is_some();
        slot.start(key.clone(), render_key);
        let raw_result = if let Some(parent) = cached_parent {
            Ok(crop_and_upscale(&parent, z, x, y))
        } else {
            let renderer = renderer.as_mut().expect("just built");
            dispatch.prepare_downloads(&key);
            renderer.switch_to(&style, shared);
            renderer
                .renderer
                .render_tile(render_z, render_x, render_y)
                .map(|image| {
                    if is_overzoom {
                        let parent = Arc::new(image.into_inner());
                        parent_cache.lock().unpoison().put(
                            (Arc::clone(&style), render_x, render_y),
                            (current_gen, Arc::clone(&parent)),
                        );
                        crop_and_upscale(&parent, z, x, y)
                    } else {
                        image.into_inner()
                    }
                })
        };
        slot.finish();
        let render_end = SystemTime::now();
        let render_ms = start.elapsed().as_millis();
        render_count += 1;
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        if render_count.is_multiple_of(TRIM_INTERVAL_TILES) {
            shared.request_burst_trim(Instant::now());
        }
        // mbgl downloads a tile's sources inside the render, so a render is only
        // GPU/CPU-bound when no download during it was slow or failed.
        let fetches_after = crate::telemetry::fetch_stats();
        let render_bound = !fetches_before.degraded_since(fetches_after);
        crate::telemetry::record_render(&RenderSample {
            label: tile_label(&style, z),
            elapsed: start.elapsed(),
            ok: raw_result.is_ok(),
            prefetch: is_prefetch,
            parent_reuse,
        });

        match raw_result {
            Ok(raw) => {
                if render_ms > SLOW_RENDER_MS && render_bound && shared.note_slow_render() {
                    // One Sentry-visible event per process. The GPU scope tags
                    // (render_device, render_device_software, gpu, vulkan_icds)
                    // travel with it, so a "Turnout ORM is slow" report becomes
                    // diagnosable instead of relying on the user to inspect their GPU.
                    let net = crate::telemetry::fetch_stats();
                    tracing::error!(
                        "ORM rendering is persistently slow: worker {id} tile '{style}' z{z} took {render_ms}ms ({render_count} rendered) with no slow tile downloads during it. Session downloads: {} total, {} slow, {} failed. Check the render_device and render_device_software tags.",
                        net.total, net.slow, net.failed
                    );
                } else if render_count.is_multiple_of(STATS_INTERVAL) || render_ms > SLOW_RENDER_MS {
                    tracing::debug!(
                        "worker {id} rendered {render_count} tiles (last: {render_ms}ms)"
                    );
                }
                let timing = RenderTiming {
                    render_start,
                    render_end,
                    encode_start: render_end,
                    encode_end: render_end,
                    parent_reuse,
                    fetches: fetches_after.total - fetches_before.total,
                    fetch_degraded: !render_bound,
                };
                let _ = encode_tx.send((key, raw, current_gen, timing));
            }
            Err(e) => {
                tracing::warn!(
                    "worker {id} failed z={render_z} x={render_x} y={render_y}: \
                     {e} ({render_ms}ms)"
                );
                renderer = None;
                // A render error aborts the whole tile (mbgl Tile mode is strict),
                // and the webview never re-requests a tile it saw an error for —
                // so grant each key one requeue before failing its waiters.
                let first_failure = failed_recently.put(key.clone(), ()).is_none();
                if !is_prefetch && first_failure {
                    let mut q = dispatch.queues.lock().unpoison();
                    q.main.push_back(key);
                    drop(q);
                    dispatch.cv.notify_one();
                } else {
                    fail_waiters(dispatch, &key);
                }
            }
        }
        if slot.abandoned() {
            tracing::warn!("worker {id}: a hung render returned after its replacement started; exiting");
            return;
        }
    }
}

async fn serve_tilejson(State(state): State<Arc<OrmTileState>>) -> impl IntoResponse {
    let key = canonical_style("orm");
    state
        .shared
        .nimby
        .record(&key, NimbyRequest::TileJson, SystemTime::now());
    serve_tilejson_for(&key, state.shared.bound_port.load(Ordering::SeqCst))
}

async fn serve_style_tilejson(
    Path(style): Path<String>,
    RawQuery(query): RawQuery,
    State(state): State<Arc<OrmTileState>>,
) -> impl IntoResponse {
    let key = style_key(&style, query.as_deref());
    state
        .shared
        .nimby
        .record(&key, NimbyRequest::TileJson, SystemTime::now());
    serve_tilejson_for(&key, state.shared.bound_port.load(Ordering::SeqCst))
}

/// The tile URL template for a style key: its URL options, if any, go after the
/// tile path, as the request that copied them had them.
fn tile_url_template(style: &str, port: u16) -> String {
    match split_style_key(style) {
        (base, Some(query)) => format!("http://127.0.0.1:{port}/{base}/{{z}}/{{y}}/{{x}}.png?{query}"),
        (base, None) => format!("http://127.0.0.1:{port}/{base}/{{z}}/{{y}}/{{x}}.png"),
    }
}

fn serve_tilejson_for(style: &str, port: u16) -> (StatusCode, [(&'static str, &'static str); 1], String) {
    let json = serde_json::json!({
        "tilejson": "3.0.0",
        "name": format!("OpenRailwayMap {style}"),
        "tiles": [tile_url_template(style, port)],
        "minzoom": 0,
        "maxzoom": 19,
        "format": "png",
        "bounds": [-180.0, -85.051_129, 180.0, 85.051_129],
    });
    (StatusCode::OK, [("content-type", "application/json")], serde_json::to_string(&json).unwrap_or_default())
}

async fn serve_tile(
    Path((style, z, y, x_png)): Path<(String, u8, u32, String)>,
    RawQuery(query): RawQuery,
    State(state): State<Arc<OrmTileState>>,
) -> Response {
    if z > MAX_REQUEST_ZOOM {
        return error_tile(StatusCode::NOT_FOUND, b"zoom out of range");
    }
    let style = style_key(&style, query.as_deref());
    let (x, screen) = tile_x(&x_png);
    let style = if screen { screen_key(&style) } else { style };
    let key: Key = (Arc::clone(&style), z, x, y);

    // Fast path: check cache before acquiring the waiters lock.
    if let Some(png) = state.cache.get(&key) {
        crate::telemetry::count_cache_hit();
        return served_tile(&state, &style, screen, png);
    }
    let (render_z, render_x, render_y) = parent_coords(z, x, y);
    let generation = state.shared.generation.load(Ordering::SeqCst);
    if state.watch.is_quarantined(
        &(Arc::clone(&style), render_z, render_x, render_y),
        generation,
        Instant::now(),
    ) {
        failed_tile(&state, &style, screen, generation, Outcome::Failed);
        return error_tile(StatusCode::INTERNAL_SERVER_ERROR, b"render hung");
    }

    crate::telemetry::count_cache_miss();
    let trace = TileTrace::start(tile_label(&style, z));
    let (tx, rx) = oneshot::channel();
    {
        // Lock order: waiters → queues → cache stripe (consistent with encoder completion).
        let mut waiters = state.dispatch.waiters.lock().unpoison();
        // Double-check under the waiters lock to close the race with a just-finished encoder.
        if let Some(png) = state.cache.get(&key) {
            crate::telemetry::count_cache_hit();
            return served_tile(&state, &style, screen, png);
        }
        if let Some(senders) = waiters.get_mut(&key) {
            senders.push(tx);
        } else {
            waiters.insert(key.clone(), vec![tx]);
            let mut q = state.dispatch.queues.lock().unpoison();
            // A real request for (style, z) makes any queued prefetch for a different
            // style or zoom dead weight — drop it before enqueuing this request.
            drop_stale_prefetch(&mut q, &style, z);
            if screen {
                q.main.push_front(key.clone());
            } else {
                q.main.push_back(key.clone());
            }
            // Drop the lowest priority request at the front and resolve its
            // waiters as `Evicted` so the client retries rather than waiting out the timeout.
            if q.main.len() > MAIN_QUEUE_CAP
                && let Some(stale) = q.main.pop_front()
                && let Some(senders) = waiters.remove(&stale)
            {
                for s in senders {
                    let _ = s.send(TileResult::Evicted);
                }
            }
            // The preview knows the exact cover and cancels requests as it
            // moves. A speculative ring would render cancelled tiles anyway.
            let prefetched = if !screen && q.main.len() <= state.worker_count {
                enqueue_prefetch_ring(&mut q, &waiters, &state.cache, &key)
            } else {
                0
            };
            drop(q);
            // Wake one worker per newly enqueued key (main + prefetch), capped at the
            // worker count, instead of stampeding all workers on every request.
            let wake = (1 + prefetched).min(state.worker_count);
            for _ in 0..wake {
                state.dispatch.cv.notify_one();
            }
        }
    }

    match tokio::time::timeout(std::time::Duration::from_secs(RENDER_TIMEOUT_SECS), rx).await {
        Ok(Ok(TileResult::Png(png, timing))) => {
            crate::telemetry::note_first_tile();
            if timing.is_some_and(|timing| !timing.parent_reuse)
                && generation == state.shared.generation.load(Ordering::SeqCst)
            {
                state
                    .shared
                    .upstream_failing
                    .store(false, Ordering::Relaxed);
            }
            trace.finish(TileOutcome::Ok, timing.as_ref());
            served_tile(&state, &style, screen, png)
        }
        Ok(Ok(TileResult::Evicted)) => {
            trace.finish(TileOutcome::Evicted, None);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Ok(TileResult::Failed)) => {
            failed_tile(&state, &style, screen, generation, Outcome::Failed);
            trace.finish(TileOutcome::Failed, None);
            error_tile(StatusCode::INTERNAL_SERVER_ERROR, b"render failed")
        }
        _ => {
            failed_tile(&state, &style, screen, generation, Outcome::TimedOut);
            trace.finish(TileOutcome::Timeout, None);
            tracing::warn!("http timeout z={z} x={x} y={y}");
            error_tile(StatusCode::GATEWAY_TIMEOUT, b"render timeout")
        }
    }
}

/// A base map tile for the preview (see [`crate::basemap_tiles`]).
async fn serve_basemap(
    Path((theme, z, y, x_png)): Path<(String, u8, u32, String)>,
    State(state): State<Arc<OrmTileState>>,
) -> Response {
    crate::basemap_tiles::serve(&state.basemap, &theme, z, y, &x_png).await
}

fn failed_tile(
    state: &OrmTileState,
    style: &Arc<str>,
    screen: bool,
    generation: u64,
    outcome: Outcome,
) {
    if generation == state.shared.generation.load(Ordering::SeqCst) {
        state.shared.upstream_failing.store(true, Ordering::Relaxed);
    }
    if !screen {
        state
            .shared
            .nimby
            .record(style, NimbyRequest::Tile(outcome), SystemTime::now());
    }
}

/// A tile response, noted as served to NIMBY Rails unless it is a screen tile.
fn served_tile(
    state: &OrmTileState,
    style: &Arc<str>,
    screen: bool,
    png: Bytes,
) -> Response {
    if !screen {
        state
            .shared
            .nimby
            .record(style, NimbyRequest::Tile(Outcome::Ok), SystemTime::now());
    }
    ok_tile(png)
}

fn ok_tile(png: Bytes) -> Response {
    (
        StatusCode::OK,
        [("content-type", "image/png"), ("cache-control", CACHE_CONTROL)],
        png,
    )
        .into_response()
}

fn error_tile(status: StatusCode, body: &'static [u8]) -> Response {
    (status, [("content-type", "text/plain")], Bytes::from_static(body)).into_response()
}

impl OrmHandle {
    /// The `TileJSON` URL for the current ORM options, for a NIMBY Rails map source that
    /// keeps these settings whatever the app is set to later.
    #[must_use]
    pub fn tilejson_url(&self) -> String {
        self.link_url(&self.query())
    }

    /// The canonical query for the current ORM options: the options that differ
    /// from the style's defaults, as `turnout_core::orm_url::encode` writes them.
    #[must_use]
    pub fn query(&self) -> String {
        turnout_core::orm_url::encode(&self.orm_options(), &url_base_state("orm"))
    }

    /// The `TileJSON` URL of a link frozen to `query`.
    #[must_use]
    pub fn link_url(&self, query: &str) -> String {
        format!("http://127.0.0.1:{}/orm/tilejson.json?{query}", self.port())
    }

    /// The port the server is bound to. Set before [`start_blocking`] returns.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.shared.bound_port.load(Ordering::SeqCst)
    }

    /// Returns the port the ORM tile server actually bound to. The server binds on a
    /// background runtime, so this polls the shared value (published at bind time)
    /// until it is set rather than assuming `PREFERRED_PORT`.
    pub async fn bound_port(&self) -> CommandResult<u16> {
        for _ in 0..PORT_WAIT_ATTEMPTS {
            let port = self.shared.bound_port.load(Ordering::SeqCst);
            if port != 0 {
                return Ok(port);
            }
            tokio::time::sleep(std::time::Duration::from_millis(PORT_WAIT_INTERVAL_MS)).await;
        }
        Err(CommandError::Server("ORM tile server not bound".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_zoom_tiles_are_their_own_parent() {
        assert_eq!(parent_coords(MAX_NATIVE_ZOOM, 100, 200), (MAX_NATIVE_ZOOM, 100, 200));
        assert_eq!(parent_coords(0, 0, 0), (0, 0, 0));
    }

    #[test]
    fn overzoom_siblings_share_one_parent() {
        // The four z20 children of z19 parent (10, 20) must all resolve to it, so
        // the parent cache renders it once and crops four times.
        let parent = (MAX_NATIVE_ZOOM, 10, 20);
        for (cx, cy) in [(20, 40), (21, 40), (20, 41), (21, 41)] {
            assert_eq!(parent_coords(MAX_NATIVE_ZOOM + 1, cx, cy), parent);
        }
        // A z22 tile resolves three levels up to the same parent.
        assert_eq!(parent_coords(MAX_NATIVE_ZOOM + 3, 10 << 3, 20 << 3), parent);
    }

    #[test]
    fn overzoom_crops_keep_the_parent_size() {
        let parent = RawImage::from_pixel(TILE_SIZE, TILE_SIZE, Rgba([1, 2, 3, 4]));
        let child = crop_and_upscale(&parent, MAX_NATIVE_ZOOM + 1, 21, 41);
        assert_eq!(child.dimensions(), (TILE_SIZE, TILE_SIZE));
        let parent = RawImage::from_pixel(TILE_SIZE * 2, TILE_SIZE * 2, Rgba([1, 2, 3, 4]));
        let child = crop_and_upscale(&parent, MAX_NATIVE_ZOOM + 1, 21, 41);
        assert_eq!(child.dimensions(), (TILE_SIZE * 2, TILE_SIZE * 2), "a 2x screen tile stays 2x");
    }

    #[test]
    fn an_encoded_tile_holds_no_spare_capacity() {
        let empty = RawImage::from_pixel(TILE_SIZE, TILE_SIZE, Rgba([0, 0, 0, 0]));
        let png = encode_png(&empty).expect("encodes");
        assert!(
            png.len() < PNG_BUFFER_START,
            "an empty tile is small: {} bytes",
            png.len()
        );
        assert_eq!(png.capacity(), png.len());
        let decoded = image::load_from_memory(&png).expect("decodes").to_rgba8();
        assert_eq!(decoded, empty);
    }

    #[test]
    fn screen_tiles_get_their_own_style_key() {
        assert_eq!(tile_x("4090.png"), (4090, false), "a NIMBY Rails tile");
        assert_eq!(tile_x("4090@1x.png"), (4090, true));
        assert_eq!(tile_x("4090@2x.png"), (4090, true), "the same tile as @1x");
        let key = screen_key(&style_key("orm", Some("tracks=maxspeed")));
        assert_eq!(&*key, "screen:orm?tracks=maxspeed");
        assert_eq!(
            split_screen(&key),
            (true, "orm?tracks=maxspeed"),
            "the URL options stay last"
        );
        assert_eq!(split_screen("orm"), (false, "orm"));
    }

    #[test]
    fn a_url_carries_the_nimby_scale() {
        use serde_json::json;
        let key = style_key("orm", Some("tracks=usage&nimbyScale=140"));
        assert_eq!(view_state(&embedded_default_state(), &key).get(NIMBY_SCALE_KEY), Some(&json!(140)));
        assert_eq!(embedded_default_state().get(NIMBY_SCALE_KEY), Some(&json!(100)), "the style declares 100%");
    }

    #[test]
    fn focusing_the_preview_wakes_an_idle_worker_to_build_its_renderer() {
        let state = test_state();
        let handle = OrmHandle {
            shutdown_tx: watch::channel(false).0,
            http_stopped: Mutex::new(None),
            shared: Arc::clone(&state.shared),
            cache: Arc::clone(&state.cache),
            dispatch: Arc::clone(&state.dispatch),
            basemap: Arc::clone(&state.basemap),
        };
        let (dispatch, shared) = (Arc::clone(&state.dispatch), Arc::clone(&state.shared));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let popped =
                pop_key_blocking(&dispatch, || shared.preview_focused.load(Ordering::SeqCst));
            let _ = done_tx.send(matches!(popped, Popped::Warm));
        });
        handle.set_preview_focused(true);
        let warmed = done_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the worker woke");
        assert!(warmed, "an idle worker is told to build its renderer");
        worker.join().expect("worker thread");
        handle.set_preview_focused(false);
        assert!(!state.shared.preview_focused.load(Ordering::SeqCst));
        handle.dispatch.stop_workers(Duration::from_secs(1));
    }

    #[test]
    fn a_wait_asked_to_warm_returns_at_once_and_a_queued_key_comes_first() {
        let dispatch = Dispatch::new();
        assert!(matches!(pop_key_blocking(&dispatch, || true), Popped::Warm));
        let key: Key = (Arc::from("orm"), 3, 1, 2);
        dispatch
            .queues
            .lock()
            .unpoison()
            .main
            .push_back(key.clone());
        assert!(matches!(pop_key_blocking(&dispatch, || true), Popped::Key(k, false) if k == key));
    }

    #[test]
    fn stop_releases_the_listener_while_the_handle_is_alive() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("listener");
        let addr = listener.local_addr().expect("local address");
        let handle = start_http(runtime, listener, &test_state()).expect("server thread");
        handle.stop();
        let rebound = std::net::TcpListener::bind(addr).expect("stop frees the port");
        drop(handle);
        drop(rebound);
    }

    #[test]
    fn stopping_wakes_idle_workers_and_waits_for_them() {
        let dispatch = Arc::new(Dispatch::new());
        let workers: Vec<_> = (0..3)
            .map(|_| {
                *dispatch.running.lock().unpoison() += 1;
                let dispatch = Arc::clone(&dispatch);
                std::thread::spawn(move || {
                    let popped = pop_key_blocking(&dispatch, || false);
                    dispatch.worker_ended();
                    matches!(popped, Popped::Stopping)
                })
            })
            .collect();
        dispatch.stop_workers(Duration::from_secs(60));
        assert_eq!(*dispatch.running.lock().unpoison(), 0, "every worker ended");
        for worker in workers {
            assert!(worker.join().expect("worker thread"), "an idle worker gets no key");
        }
    }

    fn test_shared() -> OrmShared {
        OrmShared {
            base_url: RwLock::new(DEFAULT_ORM_BASE.to_string()),
            orm_state: RwLock::new(embedded_default_state()),
            generation: AtomicU64::new(0),
            bound_port: AtomicU16::new(0),
            render_failure: Mutex::new(None),
            render_failure_logged: AtomicBool::new(false),
            slow_render_count: AtomicU64::new(0),
            slow_render_reported: AtomicBool::new(false),
            renderer_built: AtomicBool::new(false),
            trim_requested_at: Mutex::new(None),
            nimby: NimbyActivity::new(),
            upstream_failing: AtomicBool::new(false),
            preview_focused: AtomicBool::new(false),
        }
    }

    #[test]
    fn the_png_cache_is_bounded_by_bytes() {
        const TILE_BYTES: usize = 100 * 1024;
        let cache = png_cache();
        let tiles = 2 * PNG_CACHE_BYTES / TILE_BYTES;
        for x in 0..tiles {
            cache.put(
                (Arc::from("orm"), 14, x as u32, 0),
                Bytes::from(vec![0u8; TILE_BYTES]),
            );
        }
        assert!(
            cache.bytes() <= PNG_CACHE_BYTES,
            "{} bytes cached",
            cache.bytes()
        );
        assert!(
            cache.bytes() > PNG_CACHE_BYTES / 2,
            "{} bytes cached",
            cache.bytes()
        );
        assert!(
            !cache.contains(&(Arc::from("orm"), 14, 0, 0)),
            "the oldest tile is evicted"
        );
        assert!(
            cache.contains(&(Arc::from("orm"), 14, tiles as u32 - 1, 0)),
            "the newest tile stays"
        );
    }

    #[test]
    fn the_encode_queue_is_bounded() {
        let (tx, _rx) = encode_channel();
        let job = || {
            let timing = RenderTiming {
                render_start: SystemTime::UNIX_EPOCH,
                render_end: SystemTime::UNIX_EPOCH,
                encode_start: SystemTime::UNIX_EPOCH,
                encode_end: SystemTime::UNIX_EPOCH,
                parent_reuse: false,
                fetches: 0,
                fetch_degraded: false,
            };
            ((Arc::from("orm"), 0, 0, 0), RawImage::new(1, 1), 0, timing)
        };
        for _ in 0..ENCODE_QUEUE_CAP {
            assert!(tx.try_send(job()).is_ok());
        }
        assert!(
            matches!(
                tx.try_send(job()),
                Err(std::sync::mpsc::TrySendError::Full(_))
            ),
            "a full queue makes the render worker wait"
        );
    }

    fn test_state() -> Arc<OrmTileState> {
        Arc::new(OrmTileState {
            cache: Arc::new(png_cache()),
            dispatch: Arc::new(Dispatch::new()),
            shared: Arc::new(test_shared()),
            watch: Arc::new(RenderWatch::new(WORKER_COUNT)),
            basemap: BaseMapTiles::new(PathBuf::from("unused.db")),
            worker_count: WORKER_COUNT,
        })
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(future)
    }

    /// Serves a cached tile at `x_png` (`x.png` or `x@2x.png`) through `serve_tile`.
    fn serve_cached_tile(state: &Arc<OrmTileState>, x_png: &str, query: &str) -> StatusCode {
        let (x, screen) = tile_x(x_png);
        let style = style_key("orm", Some(query));
        let style = if screen { screen_key(&style) } else { style };
        state
            .cache
            .put((style, 14, x, 5), Bytes::from_static(b"png"));
        let path = Path(("orm".to_owned(), 14, 5, x_png.to_owned()));
        block_on(serve_tile(
            path,
            RawQuery(Some(query.to_owned())),
            State(Arc::clone(state)),
        ))
        .status()
    }

    #[test]
    fn preview_queue_preserves_arrival_order_without_a_prefetch_ring() {
        let state = test_state();
        block_on(async {
            let request = |x: &str| {
                serve_tile(
                    Path(("orm".into(), 14, 5409, x.into())),
                    RawQuery(None),
                    State(Arc::clone(&state)),
                )
            };
            let mut centre = std::pin::pin!(request("8580@1x.png"));
            let mut edge = std::pin::pin!(request("8581@1x.png"));
            assert!(futures::poll!(&mut centre).is_pending());
            assert!(futures::poll!(&mut edge).is_pending());
            let pop = || try_pop_key(&state.dispatch).map(|(key, _)| key.2);
            assert_eq!(pop(), Some(8580));
            assert_eq!(pop(), Some(8581));
            assert_eq!(pop(), None);

            let mut earlier = std::pin::pin!(request("8582.png"));
            let mut latest = std::pin::pin!(request("8583.png"));
            assert!(futures::poll!(&mut earlier).is_pending());
            assert!(futures::poll!(&mut latest).is_pending());
            assert_eq!(pop(), Some(8583));
            assert_eq!(pop(), Some(8582));
        });
    }

    #[test]
    fn a_nimby_tile_is_recorded_against_its_link_and_a_screen_tile_is_not() {
        let state = test_state();
        let activity = || state.shared.nimby.snapshot();

        assert_eq!(
            serve_cached_tile(&state, "8@2x.png", "tracks=maxspeed"),
            StatusCode::OK
        );
        assert_eq!(
            activity(),
            [],
            "the preview's screen tile is not NIMBY Rails"
        );

        assert_eq!(
            serve_cached_tile(&state, "8.png", "tracks=maxspeed&unknown=1"),
            StatusCode::OK
        );
        let links = activity();
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].view, "orm");
        assert_eq!(
            links[0].query.as_deref(),
            Some("tracks=maxspeed"),
            "keyed by the canonical query"
        );
        assert!(links[0].tile_at.is_some());
        assert_eq!(links[0].tilejson_at, None);
    }

    fn complete_tile(state: &Arc<OrmTileState>, x: &str, reply: TileResult) -> StatusCode {
        block_on(async {
            let mut request = std::pin::pin!(serve_tile(
                Path(("orm".into(), 14, 5409, x.into())),
                RawQuery(None),
                State(Arc::clone(state)),
            ));
            assert!(futures::poll!(&mut request).is_pending());
            let sender = state
                .dispatch
                .waiters
                .lock()
                .unpoison()
                .drain()
                .flat_map(|(_, senders)| senders)
                .next()
                .expect("tile waiter");
            assert!(sender.send(reply).is_ok());
            request.await.status()
        })
    }

    #[test]
    fn failed_game_tiles_count_as_activity_but_preview_failures_do_not() {
        let state = test_state();
        let failing = || state.shared.upstream_failing.load(Ordering::Relaxed);
        assert_eq!(
            complete_tile(&state, "8580@1x.png", TileResult::Failed),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(state.shared.nimby.snapshot(), []);
        assert!(failing());
        assert_eq!(
            complete_tile(&state, "8580.png", TileResult::Failed),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let links = state.shared.nimby.snapshot();
        assert!(links[0].tile_at.is_some());
        assert_eq!(links[0].last_outcome, Some(Outcome::Failed));
        assert_eq!(links[0].failed_tiles, 1);
        assert_eq!(
            serve_cached_tile(&state, "8@2x.png", "tracks=usage"),
            StatusCode::OK
        );
        assert!(failing());
        let timing = RenderTiming {
            render_start: SystemTime::UNIX_EPOCH,
            render_end: SystemTime::UNIX_EPOCH,
            encode_start: SystemTime::UNIX_EPOCH,
            encode_end: SystemTime::UNIX_EPOCH,
            parent_reuse: false,
            fetches: 1,
            fetch_degraded: false,
        };
        let fresh = TileResult::Png(Bytes::from_static(b"png"), Some(timing));
        assert_eq!(complete_tile(&state, "8581.png", fresh), StatusCode::OK);
        assert!(!failing());
        let recovered = state.shared.nimby.snapshot();
        assert_eq!(recovered[0].last_outcome, Some(Outcome::Ok));
        assert_eq!(recovered[0].failed_tiles, 1);
    }

    #[test]
    fn a_copied_links_tilejson_and_tiles_share_one_entry() {
        use serde_json::json;
        let state = test_state();
        let handle = OrmHandle {
            shutdown_tx: watch::channel(false).0,
            http_stopped: Mutex::new(None),
            shared: Arc::clone(&state.shared),
            cache: Arc::clone(&state.cache),
            dispatch: Arc::clone(&state.dispatch),
            basemap: Arc::clone(&state.basemap),
        };
        handle.set_orm_options(
            json!({"tracks": "maxspeed", "theme": "dark"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        let url = handle.tilejson_url();
        let (_, query) = url
            .split_once('?')
            .expect("a copied link carries its options");

        let tilejson = block_on(serve_style_tilejson(
            Path("orm".to_owned()),
            RawQuery(Some(query.to_owned())),
            State(Arc::clone(&state)),
        ));
        assert_eq!(tilejson.into_response().status(), StatusCode::OK);
        assert!(
            handle.nimby_activity().is_empty(),
            "a clipboard preview read only TileJSON"
        );
        assert_eq!(serve_cached_tile(&state, "8.png", query), StatusCode::OK);

        let links = handle.nimby_activity();
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(
            links[0].query.as_deref(),
            Some(query),
            "the entry matches the copied link's query"
        );
        assert!(links[0].tilejson_at.is_some() && links[0].tile_at.is_some());
    }

    #[test]
    fn the_bare_tilejson_is_the_link_that_follows_the_app() {
        let state = test_state();
        let tilejson = block_on(serve_tilejson(State(Arc::clone(&state))));
        assert_eq!(tilejson.into_response().status(), StatusCode::OK);
        let links = state.shared.nimby.snapshot();
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(
            (links[0].view.as_str(), links[0].query.as_deref()),
            ("orm", None)
        );
        assert!(links[0].tilejson_at.is_some());
        assert_eq!(links[0].tile_at, None);
    }

    #[test]
    fn set_orm_options_bumps_the_generation_once_per_change() {
        use serde_json::json;
        let handle = OrmHandle {
            shutdown_tx: watch::channel(false).0,
            http_stopped: Mutex::new(None),
            shared: Arc::new(test_shared()),
            cache: Arc::new(png_cache()),
            dispatch: Arc::new(Dispatch::new()),
            basemap: BaseMapTiles::new(PathBuf::from("unused.db")),
        };
        let generation = || handle.shared.generation.load(Ordering::SeqCst);
        let preset = json!({"tracks": "speed", "signals": ["main"], "platforms": "none"});
        let preset = preset.as_object().cloned().unwrap_or_default();

        handle.set_orm_options(preset.clone());
        assert_eq!(generation(), 1);
        assert_eq!(handle.orm_options().get("tracks"), Some(&json!("speed")));
        handle.set_orm_options(preset);
        assert_eq!(generation(), 1, "unchanged values cause no rebuild");
        handle.set_orm_options(json!({"tracks": "gauge"}).as_object().cloned().unwrap_or_default());
        assert_eq!(generation(), 2);
    }

    #[test]
    fn rebase_style_points_glyphs_at_orm_sorlie_io() {
        let json = r#"{"glyphs":"https://openrailwaymap.app/font/{fontstack}/{range}.pbf","sprite":"https://openrailwaymap.app/sprite/symbols","sources":{"high":{"tiles":["https://openrailwaymap.app/railway_line_high,railway_text_km/{z}/{x}/{y}"]}}}"#;
        let out = rebase_style(json, STYLE_SOURCE_BASE);
        assert!(out.contains("\"glyphs\":\"https://orm.sorlie.io/glyphs/{fontstack}/{range}.pbf\""), "{out}");
        // Tiles and sprite stay on the style's own host when that is the base.
        assert!(out.contains("https://openrailwaymap.app/railway_line_high"));
        assert!(out.contains("https://openrailwaymap.app/sprite/symbols"));
        assert!(!out.contains("openrailwaymap.app/font/"));
    }

    /// The style build keeps option gates out of `layout.visibility`, in metadata
    /// that `gates_to_visibility` turns back into visibility expressions at load, and
    /// drops upstream's `encoding: mlt`, as maplibre-native decodes every vector
    /// source as MVT; this guards both.
    #[test]
    fn embedded_styles_are_native_compatible() {
        for (name, json) in STYLES {
            let style: serde_json::Value = serde_json::from_str(json).expect("embedded style parses");
            for layer in style["layers"].as_array().expect("layers") {
                let visibility = &layer["layout"]["visibility"];
                assert!(
                    visibility.is_null() || visibility.is_string(),
                    "{name} layer {} has an expression visibility",
                    layer["id"]
                );
            }
            for (source, def) in style["sources"].as_object().expect("sources") {
                assert!(def.get("encoding").is_none(), "{name} source {source} sets an encoding");
            }
        }
    }

    /// Whether `needle` occurs anywhere in `expr`, including inside objects such as
    /// a whole layer.
    fn mentions(expr: &serde_json::Value, needle: &serde_json::Value) -> bool {
        expr == needle
            || expr.as_array().is_some_and(|items| items.iter().any(|e| mentions(e, needle)))
            || expr.as_object().is_some_and(|fields| fields.values().any(|e| mentions(e, needle)))
    }

    /// The expressions `filter` ANDs together: its `all` arguments, flattened.
    fn conjuncts(filter: &serde_json::Value) -> Vec<&serde_json::Value> {
        match filter.as_array().map(Vec::as_slice) {
            Some([all, rest @ ..]) if all == "all" => rest.iter().flat_map(conjuncts).collect(),
            _ => vec![filter],
        }
    }

    /// What a layer's Levels clause matches the selection against: the feature's
    /// `band` name and its `level` number (as a string).
    struct LevelTerms {
        band: serde_json::Value,
        level: serde_json::Value,
    }

    /// Whether `expr` is the Levels clause `["any", ["<", ["zoom"], LEVELS_MIN_ZOOM],
    /// ["in", band, ["global-state", LEVELS_KEY]], ["in", ["to-string", level],
    /// ["global-state", LEVELS_KEY]]]`.
    fn is_level_clause(expr: &serde_json::Value, terms: &LevelTerms) -> bool {
        use turnout_core::orm_levels::{LEVELS_KEY, LEVELS_MIN_ZOOM};
        *expr
            == serde_json::json!([
                "any",
                ["<", ["zoom"], LEVELS_MIN_ZOOM],
                ["in", terms.band, ["global-state", LEVELS_KEY]],
                ["in", ["to-string", terms.level], ["global-state", LEVELS_KEY]]
            ])
    }

    /// Whether `filter` ANDs in the Levels clause with `terms` exactly once: alone,
    /// or as an argument of `all` (nested `all`s too, since the dasharray split
    /// wraps filters after the clause is added).
    fn is_level_gated(filter: &serde_json::Value, terms: &LevelTerms) -> bool {
        conjuncts(filter).into_iter().filter(|e| is_level_clause(e, terms)).count() == 1
    }

    /// The band and level expressions the style build gives line layers and
    /// platform (and platform edge) layers. The band comes from a numeric `layer`
    /// when the feature has one, else lines fall back to their tunnel / bridge
    /// flags and platforms to ground. The level is the `layer`, else -1 for a
    /// line in a tunnel, +1 on a bridge and 0 otherwise, clamped to the range of
    /// `LEVELS`.
    fn level_terms() -> (LevelTerms, LevelTerms) {
        use serde_json::json;
        use turnout_core::orm_levels::{LEVELS, LEVEL_BANDS};
        let [underground, ground, elevated] = LEVEL_BANDS;
        let layer = json!(["number", ["get", "layer"], 0]);
        let by_layer = json!(["case", ["<", layer, 0], underground, [">", layer, 0], elevated, ground]);
        let bound = |level: &str| level.parse::<i8>().expect("numeric level");
        let (lowest, highest) = (bound(LEVELS[0]), bound(LEVELS[LEVELS.len() - 1]));
        let clamp = |level| json!(["max", lowest, ["min", highest, level]]);
        let line = LevelTerms {
            band: json!([
                "case",
                ["has", "layer"], by_layer,
                ["==", ["get", "tunnel"], true], underground,
                ["==", ["get", "bridge"], true], elevated,
                ground
            ]),
            level: clamp(json!([
                "case",
                ["has", "layer"], layer,
                ["==", ["get", "tunnel"], true], -1,
                ["==", ["get", "bridge"], true], 1,
                0
            ])),
        };
        let platform = LevelTerms { band: json!(["case", ["has", "layer"], by_layer, ground]), level: clamp(layer) };
        (line, platform)
    }

    /// The Levels option gates every line and platform layer on the `levels`
    /// global-state with its source layer's band and level. Every other layer,
    /// including the low-zoom lines and the kilometre labels (which carry no level
    /// data), stays ungated.
    #[test]
    fn level_filter_gates_line_and_platform_layers() {
        const LEVEL_SOURCE_LAYERS: [&str; 3] =
            ["railway_line_high", "standard_railway_platforms", "standard_railway_platform_edges"];
        let (line, platform) = level_terms();
        let terms = [&line, &platform, &platform];
        let gate = serde_json::json!(["global-state", turnout_core::orm_levels::LEVELS_KEY]);
        let style: serde_json::Value = serde_json::from_str(STYLES[0].1).expect("embedded style parses");
        let (mut gated, mut km, mut low_zoom) = ([0; LEVEL_SOURCE_LAYERS.len()], 0, 0);
        for layer in style["layers"].as_array().expect("layers") {
            let source_layer = layer["source-layer"].as_str().unwrap_or_default();
            if let Some(i) = LEVEL_SOURCE_LAYERS.iter().position(|s| *s == source_layer) {
                assert!(
                    is_level_gated(&layer["filter"], terms[i]),
                    "layer {} has no {source_layer} levels clause: {}",
                    layer["id"],
                    layer["filter"]
                );
                gated[i] += 1;
                continue;
            }
            assert!(!mentions(layer, &gate), "ungated layer {} mentions the levels state", layer["id"]);
            km += usize::from(source_layer == "railway_text_km");
            low_zoom += usize::from(source_layer.ends_with("_railway_line_low"));
        }
        assert!(
            gated.iter().all(|n| *n > 0) && km > 0 && low_zoom > 0,
            "{gated:?} gated per {LEVEL_SOURCE_LAYERS:?}, {km} km, {low_zoom} low-zoom"
        );
    }

    #[test]
    fn rebase_style_swaps_host_but_keeps_glyphs_on_orm_sorlie_io() {
        let json = r#"{"glyphs":"https://openrailwaymap.app/font/{fontstack}/{range}.pbf","sources":{"high":{"tiles":["https://openrailwaymap.app/railway_line_high/{z}/{x}/{y}"]}}}"#;
        let out = rebase_style(json, "http://localhost:8000");
        // A self-hosted base moves tiles; glyphs stay on orm.sorlie.io.
        assert!(out.contains("\"glyphs\":\"https://orm.sorlie.io/glyphs/{fontstack}/{range}.pbf\""), "{out}");
        assert!(out.contains("http://localhost:8000/railway_line_high"));
        assert!(!out.contains("openrailwaymap.app"));
    }

    #[test]
    fn rebase_style_moves_bundled_style_to_default_base() {
        let out = rebase_style(STYLES[0].1, DEFAULT_ORM_BASE);
        let style: serde_json::Value = serde_json::from_str(&out).expect("rebased style parses");
        assert_eq!(style["glyphs"], crate::orm_glyphs::GLYPHS_URL);
        let tiles: Vec<&str> = style["sources"]
            .as_object()
            .expect("sources")
            .values()
            .filter_map(|s| s["tiles"].as_array())
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_ne!(tiles, [] as [&str; 0]);
        assert!(tiles.iter().all(|t| t.starts_with("https://orm.sorlie.io/")), "{tiles:?}");
        assert!(!out.contains(STYLE_SOURCE_BASE));
    }

    #[test]
    fn views_and_styles_keep_their_name_and_others_fall_back_to_orm() {
        assert_eq!(&*canonical_style("signals"), "signals");
        assert_eq!(&*canonical_style("orm"), "orm");
        assert_eq!(&*canonical_style("nope"), "orm");
    }

    #[test]
    fn views_render_from_the_orm_style() {
        assert_eq!(style_json("speed"), STYLES[0].1);
        assert_eq!(style_json("nope"), STYLES[0].1);
    }

    #[test]
    fn every_view_names_a_classic_preset() {
        for (view, preset) in VIEWS {
            assert!(turnout_core::orm_presets::classic_state(preset).is_some(), "{view}: no preset {preset}");
        }
    }

    #[test]
    fn view_state_sets_preset_keys_and_keeps_the_rest_shared() {
        use serde_json::json;
        use turnout_core::orm_levels::LEVELS_KEY;
        let mut shared = embedded_default_state();
        shared.insert(LEVELS_KEY.to_owned(), json!(["underground"]));
        shared.insert("theme".to_owned(), json!("dark"));
        shared.insert("platforms".to_owned(), json!("height"));

        let state = view_state(&shared, "signals");
        assert_eq!(state.get("tracks"), Some(&json!("train_protection")));
        assert_eq!(state.get("boxes"), Some(&json!("plain")));
        assert_eq!(state.get("platforms"), Some(&json!(turnout_core::orm_presets::NONE)));
        assert_eq!(state.get(LEVELS_KEY), Some(&json!(["underground"])));
        assert_eq!(state.get("theme"), Some(&json!("dark")));
        assert_eq!(state.len(), shared.len());
    }

    #[test]
    fn url_options_render_over_the_defaults_not_the_app_settings() {
        use serde_json::json;
        let mut shared = embedded_default_state();
        shared.insert("tracks".to_owned(), json!("electrification"));
        shared.insert("theme".to_owned(), json!("dark"));

        let key = style_key("orm", Some("signals=electricity&tracks=maxspeed"));
        let state = view_state(&shared, &key);
        assert_eq!(state.get("tracks"), Some(&json!("maxspeed")));
        assert_eq!(state.get("signals"), Some(&json!(["electricity"])));
        assert_eq!(state.get("theme"), Some(&json!("light")), "the app's theme doesn't leak into a URL");
        assert_eq!(view_state(&shared, "orm").get("tracks"), Some(&json!("electrification")), "plain /orm/ follows the app");
    }

    #[test]
    fn a_query_without_options_follows_the_app() {
        use serde_json::json;
        let mut shared = embedded_default_state();
        shared.insert("tracks".to_owned(), json!("electrification"));
        let key = style_key("orm", Some("v=3"));
        assert_eq!(&*key, "orm", "the preview map's cache buster is not a URL setting");
        assert_eq!(view_state(&shared, &key).get("tracks"), Some(&json!("electrification")));
    }

    #[test]
    fn equal_url_options_share_one_style_key() {
        let a = style_key("orm", Some("tracks=maxspeed&signals=electricity"));
        let b = style_key("orm", Some("signals=electricity&tracks=maxspeed&unknown=1"));
        assert_eq!(a, b);
        assert_eq!(&*style_key("orm", Some("")), "orm", "an empty query is the live style");
        assert_eq!(style_json(&a), STYLES[0].1);
        assert_eq!(&*style_key("speed", Some("tracks=usage")), "speed?tracks=usage", "a view keeps its name");
    }

    #[test]
    fn tilejson_keeps_the_url_options_on_the_tile_url() {
        let key = style_key("orm", Some("tracks=maxspeed"));
        assert_eq!(tile_url_template(&key, 17854), "http://127.0.0.1:17854/orm/{z}/{y}/{x}.png?tracks=maxspeed");
        assert_eq!(tile_url_template("orm", 17854), "http://127.0.0.1:17854/orm/{z}/{y}/{x}.png");
    }

    #[test]
    fn every_style_option_round_trips_through_a_url() {
        use serde_json::{Value, json};
        let defaults = url_base_state("orm");
        let changed = |value: &Value| match value {
            Value::String(_) => Some(json!("changed_value")),
            Value::Bool(b) => Some(json!(!b)),
            Value::Number(_) => Some(json!(1990)),
            Value::Array(items) if items.is_empty() => Some(json!(["electricity", "speed"])),
            Value::Array(items) => Some(Value::Array(items[..1].to_vec())),
            Value::Null | Value::Object(_) => None,
        };
        for (key, default) in &defaults {
            let Some(value) = changed(default) else { continue };
            let mut state = defaults.clone();
            state.insert(key.clone(), value.clone());
            let query = turnout_core::orm_url::encode(&state, &defaults);
            let decoded = turnout_core::orm_url::decode(&query, &defaults);
            assert_eq!(decoded.get(key), Some(&value), "{key} via {query}");
        }
        let mut no_levels = defaults.clone();
        no_levels.insert(turnout_core::orm_levels::LEVELS_KEY.to_owned(), json!([]));
        let query = turnout_core::orm_url::encode(&no_levels, &defaults);
        assert_eq!(turnout_core::orm_url::decode(&query, &defaults), no_levels, "an empty list survives: {query}");
    }

    #[test]
    fn screen_tiles_render_at_the_website_scale() {
        use serde_json::json;
        let url = style_key("orm", Some("tracks=usage&nimbyScale=140"));
        let shared = embedded_default_state();
        assert_eq!(render_state(&shared, &url).get(NIMBY_SCALE_KEY), Some(&json!(140)));
        let screen = render_state(&shared, &screen_key(&url));
        assert_eq!(screen.get(NIMBY_SCALE_KEY), Some(&json!(NIMBY_SCALE_SCREEN)));
        assert_eq!(screen.get("tracks"), Some(&json!("usage")), "the URL options still apply");
    }

    #[test]
    fn sustained_rendering_does_not_postpone_a_pending_trim() {
        let shared = test_shared();
        let start = Instant::now();
        shared.request_burst_trim(start);
        shared.request_burst_trim(start + TRIM_DELAY / 2);
        assert!(shared.take_due_trim(start + TRIM_DELAY));
        assert!(!shared.take_due_trim(start + TRIM_DELAY));
    }

    #[test]
    fn a_trim_waits_for_the_dropped_renderers_to_free() {
        let shared = test_shared();
        let now = Instant::now();
        assert!(!shared.take_due_trim(now), "nothing dropped");
        shared.request_trim();
        assert!(!shared.take_due_trim(Instant::now()), "too soon after the drop");
        assert!(shared.take_due_trim(Instant::now() + TRIM_DELAY));
        assert!(!shared.take_due_trim(Instant::now() + TRIM_DELAY), "one trim per request");
    }

    #[test]
    fn an_idle_wait_times_out_and_a_queued_key_ends_it() {
        let dispatch = Dispatch::new();
        let wait = Duration::from_millis(20);
        assert!(matches!(pop_key_timeout(&dispatch, wait), Popped::TimedOut));
        let key: Key = (Arc::from("orm"), 14, 1, 2);
        dispatch
            .queues
            .lock()
            .unpoison()
            .main
            .push_back(key.clone());
        assert!(matches!(pop_key_timeout(&dispatch, wait), Popped::Key(k, false) if k == key));
        dispatch.stopping.store(true, Ordering::SeqCst);
        assert!(matches!(pop_key_timeout(&dispatch, wait), Popped::Stopping));
    }

    #[test]
    fn a_failed_build_only_disables_orm_when_nothing_ever_rendered() {
        assert_eq!(on_build_failure(true), BuildFailure::FailTile, "GPU memory pressure");
        assert_eq!(on_build_failure(false), BuildFailure::Disable, "no usable GPU");
    }

    #[test]
    fn speed_labels_follow_the_speed_unit_option() {
        let style: serde_json::Value = serde_json::from_str(STYLES[0].1).expect("embedded style parses");
        let labels: Vec<String> = style["layers"]
            .as_array()
            .expect("layers")
            .iter()
            .map(|layer| layer["layout"]["text-field"].to_string())
            .filter(|field| field.contains("speed_label"))
            .collect();
        assert!(!labels.is_empty(), "the style draws speed labels");
        assert!(labels.iter().all(|field| field.contains("speedUnit")), "every speed label reads speedUnit");
    }

    #[test]
    fn embedded_style_declares_the_option_defaults() {
        use serde_json::json;
        let state = embedded_default_state();
        assert_eq!(state.get("tracks"), Some(&json!("usage")));
        assert_eq!(state.get("speedUnit"), Some(&json!("tagged")));
        assert_eq!(state.get("platforms"), Some(&json!("plain")));
        assert_eq!(state.get("boxes"), Some(&json!("none")));
        assert_eq!(state.get("signals"), Some(&json!([])));
        // Turnout serves no OpenHistoricalMap source.
        assert_eq!(state.get("openHistoricalMap"), Some(&json!(false)));
    }

    /// Saved NIMBY Rails URLs carry only the options that differ from the bundled
    /// defaults, and the legacy view URLs render the classic presets, so these
    /// values are part of every saved URL's meaning (INV-U5, INV-U7). Change the
    /// golden file only together with a migration for URLs already saved.
    const ORM_GOLDEN: &str = include_str!("../tests/fixtures/orm-golden.json");

    fn orm_golden() -> serde_json::Value {
        serde_json::from_str(ORM_GOLDEN).expect("the golden file parses")
    }

    fn option_pairs(options: &[(&str, turnout_core::orm_presets::Literal)]) -> serde_json::Value {
        options
            .iter()
            .map(|(key, value)| serde_json::json!([key, value.to_value()]))
            .collect()
    }

    #[test]
    fn golden_orm_style_defaults() {
        assert_eq!(
            serde_json::Value::Object(embedded_default_state()),
            orm_golden()["orm_defaults"]
        );
        assert_eq!(
            serde_json::Value::Object(url_base_state("orm")),
            orm_golden()["orm_defaults"]
        );
    }

    #[test]
    fn golden_classic_presets() {
        use turnout_core::orm_presets::{CLASSIC_PRESETS, DETAILS_OFF};
        let presets: serde_json::Value = CLASSIC_PRESETS
            .iter()
            .map(|(name, options)| serde_json::json!([name, option_pairs(options)]))
            .collect();
        assert_eq!(option_pairs(DETAILS_OFF), orm_golden()["details_off"]);
        assert_eq!(presets, orm_golden()["classic_presets"]);
    }

    #[test]
    fn golden_legacy_view_names() {
        let views: serde_json::Value = VIEWS
            .iter()
            .map(|(view, preset)| serde_json::json!([view, preset]))
            .collect();
        assert_eq!(views, orm_golden()["views"]);
        for (view, _) in VIEWS {
            assert_eq!(
                &*canonical_style(view),
                *view,
                "{view} keeps its own renders"
            );
        }
    }

    #[test]
    fn a_url_without_a_query_follows_the_live_options() {
        use serde_json::json;
        let mut live = embedded_default_state();
        live.insert("tracks".to_owned(), json!("electrification"));
        live.insert("theme".to_owned(), json!("dark"));
        live.insert(NIMBY_SCALE_KEY.to_owned(), json!(140));
        for style in std::iter::once("orm").chain(VIEWS.iter().map(|(view, _)| *view)) {
            let key = style_key(style, None);
            assert_eq!(&*key, style, "no query, no URL options");
            let state = render_state(&live, &key);
            assert_eq!(state.get("theme"), Some(&json!("dark")), "{style}");
            assert_eq!(state.get(NIMBY_SCALE_KEY), Some(&json!(140)), "{style}");
        }
        assert_eq!(
            render_state(&live, "orm").get("tracks"),
            Some(&json!("electrification"))
        );
        live.insert("tracks".to_owned(), json!("gauge"));
        assert_eq!(
            render_state(&live, "orm").get("tracks"),
            Some(&json!("gauge")),
            "a later change applies too"
        );
    }

    #[test]
    fn embedded_style_draws_every_level_by_default() {
        use turnout_core::orm_levels::{LEVELS, LEVELS_KEY};
        let state = embedded_default_state();
        assert_eq!(state.get(LEVELS_KEY), Some(&serde_json::json!(LEVELS)));
    }

    #[test]
    fn every_embedded_gate_evaluates_for_each_view() {
        // A gate the evaluator can't read would fall back to a per-feature filter.
        let shared = embedded_default_state();
        let style: serde_json::Value = serde_json::from_str(STYLES[0].1).expect("embedded style");
        let gates: Vec<&serde_json::Value> = style["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|layer| layer["metadata"].get(turnout_core::orm_style::VISIBLE_KEY))
            .collect();
        assert_ne!(gates, [] as [&serde_json::Value; 0]);
        for (view, _) in STYLES.iter().chain(VIEWS) {
            let state = view_state(&shared, view);
            for gate in &gates {
                let shown = turnout_core::orm_style::evaluate(gate, &state);
                assert!(matches!(shown, Some(serde_json::Value::Bool(_))), "{view}: {gate}");
            }
        }
    }

    /// A renderer serves every option set from one style, so each option gate must
    /// become a visibility expression. A gate left in a filter would evaluate for
    /// every feature of a hidden layer, most of a tile's render time.
    #[test]
    fn every_embedded_gate_becomes_a_visibility_expression() {
        use turnout_core::orm_style::{VISIBLE_KEY, gates_to_visibility};
        let original: serde_json::Value = serde_json::from_str(STYLES[0].1).expect("embedded style");
        let converted: serde_json::Value =
            serde_json::from_str(&gates_to_visibility(STYLES[0].1)).expect("converted style");
        let layers = |style: &serde_json::Value| style["layers"].as_array().cloned().unwrap_or_default();
        let mut gated = 0;
        for (before, after) in layers(&original).iter().zip(layers(&converted).iter()) {
            assert_eq!(before["filter"], after["filter"], "layer {} gained a filter", before["id"]);
            let Some(gate) = before["metadata"].get(VISIBLE_KEY) else { continue };
            assert_eq!(
                after["layout"]["visibility"],
                serde_json::json!(["case", gate, "visible", "none"]),
                "layer {}",
                before["id"]
            );
            gated += 1;
        }
        assert!(gated > 0);
        assert!(!converted.to_string().contains(VISIBLE_KEY));
    }

    #[test]
    fn view_state_of_a_style_is_the_shared_state() {
        let mut shared = embedded_default_state();
        shared.insert("tracks".to_owned(), serde_json::json!("gauge"));
        assert_eq!(view_state(&shared, "orm"), shared);
    }

    #[test]
    fn render_failure_is_recorded_and_logged_once() {
        let shared = test_shared();
        assert_eq!(shared.render_failure(), None);
        let gpu: Box<dyn std::error::Error + Send + Sync> = "ErrorInitializationFailed".into();
        // First failure logs (returns true) and records a user-facing reason.
        assert!(shared.note_render_failure(&*gpu));
        let reason = shared.render_failure().expect("reason recorded");
        assert!(reason.contains("ErrorInitializationFailed"));
        assert!(reason.contains("graphics drivers"));
        // Every later failure (one per worker per pass) stays quiet.
        assert!(!shared.note_render_failure(&*gpu));
        assert!(!shared.note_render_failure(&*gpu));
    }

    #[test]
    fn style_load_failure_does_not_blame_the_gpu() {
        let shared = test_shared();
        let style: Box<dyn std::error::Error + Send + Sync> =
            Box::new(StyleLoadError("ORM style 'orm' failed to load: bad escape".into()));
        assert!(shared.note_render_failure(&*style));
        let reason = shared.render_failure().expect("reason recorded");
        assert!(reason.contains("ORM style 'orm' failed to load: bad escape"));
        assert!(!reason.contains("graphics drivers"));
        assert!(!reason.contains("Vulkan"));
    }

    #[test]
    fn slow_render_reports_once_after_streak() {
        let shared = test_shared();
        // Below the streak: a few slow renders don't fire (cold cache, one-off stall).
        for _ in 0..SLOW_RENDER_STREAK - 1 {
            assert!(!shared.note_slow_render());
        }
        // Crossing the streak fires exactly once.
        assert!(shared.note_slow_render());
        // Every later slow render stays quiet.
        assert!(!shared.note_slow_render());
        assert!(!shared.note_slow_render());
    }
}
