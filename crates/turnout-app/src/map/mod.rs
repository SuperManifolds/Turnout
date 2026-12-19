//! The map: raster tiles from Turnout's own servers (the rail overlay and the
//! map sources) over a CARTO base map, painted with `Window::paint_uploaded_image` from
//! one canvas per layer. Camera, tile cover, fallback planning and the decoded
//! byte budget live in `turnout_core`; this module fetches, decodes, paints and
//! handles input.
//!
//! The map talks to the rest of the app through [`MapServices`]: a
//! [`TileSource`], a [`Geocoder`] and a [`ViewStore`].

pub mod basemap;
pub mod disk_cache;
pub mod fixture;
pub mod http;
pub mod input;
pub mod layer;
pub mod search;
pub mod search_box;
pub mod source;
pub mod store;
pub mod view;

mod paint;
mod snapshot;

pub use snapshot::MapPicture;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, MouseDownEvent, PinchEvent, Pixels, Point, ScrollEvent, Subscription, Task,
    Window,
};
use tokio::sync::Semaphore;
use turnout_core::map_camera::{Camera, CameraAnimation, Viewport};
use turnout_core::tile_budget::{
    MAX_ANCESTOR_DEPTH, Rung, Sampling, VISIBLE_BUDGET, choose_rung, decoded_budget,
};
use turnout_core::tile_cover::{TileId, cover};
use turnout_core::tile_plan::{bleed, plan};
use turnout_core::web_mercator::{LngLat, LngLatBounds, Rect, project};

use self::basemap::BaseMap;
use self::input::{BUTTON_ZOOM, DOUBLE_CLICK_ZOOM, KEY_PAN_PX, Pinch, ZOOM_LIMITS, scroll_zoom};
use self::layer::{GroupTiles, Layer, LayerKey, ORM_OPACITY, OrmPreview};
use self::search::Geocoder;
use self::search_box::{Destination, SearchBox, SearchBoxEvent};
use self::source::{Fetched, TileError, TileRequest, TileSource, decode};
use self::store::{Outcome, TileKey, TileStore, Upload};
use self::view::{DEFAULT_VIEW, MapView, ViewStore};

/// The camera counts as idle, and is saved, this long after it last moved.
pub const IDLE_DELAY: Duration = Duration::from_millis(500);
/// Length of an animated fly-to or fit.
const FLY_DURATION: Duration = Duration::from_millis(400);
/// Space kept around fitted bounds, in logical pixels.
const FIT_PADDING: f64 = 40.0;
/// Images up to this width share atlas pages and need a sampling margin.
const PACKED_MAX_PX: u32 = 512;
/// A base, two sources and rail can all fill their normal request limits.
/// Further layers share this FIFO instead of each buffering six more bodies.
const MAX_FETCHES: usize = 26;
/// At most eight 512 px BGRA tiles (8 MiB) decoding or awaiting paint.
const MAX_UPLOADS: usize = 8;
/// Zoom used for a search result without bounds.
const PLACE_ZOOM: f64 = 14.0;
/// Viewport assumed for fitting before the first layout.
const FALLBACK_VIEWPORT: Viewport = Viewport {
    width: 1024.0,
    height: 768.0,
};

/// What the map needs from the rest of the app.
#[derive(Clone)]
pub struct MapServices {
    pub tiles: Arc<dyn TileSource>,
    pub geocoder: Arc<dyn Geocoder>,
    pub views: Arc<dyn ViewStore>,
}

pub enum TileMapEvent {
    /// The camera stopped moving; it has been saved to the view store.
    CameraIdle(Camera),
    /// A layer's tile could not be loaded.
    LayerError(LayerKey, TileError),
}

/// One layer's draw list for a frame.
type LayerPaint = Vec<paint::Sprite>;

struct FramePlan {
    rung: Rung,
    paints: Vec<LayerPaint>,
    painted: Vec<TileKey>,
    wanted: HashSet<TileKey>,
    backlog: Vec<TileKey>,
    visible_bytes: usize,
}

/// The main window owns the map. Reports in another window can find it
/// without keeping its decoded tiles alive after the main window closes.
struct OpenMap(gpui::WeakEntity<TileMap>);

impl gpui::Global for OpenMap {}

pub struct TileMap {
    services: MapServices,
    camera: Camera,
    bounds: Bounds<Pixels>,
    scale: f32,
    base: BaseMap,
    base_layer: Option<Layer>,
    /// CARTO answered with its watermark: show the placeholder instead.
    base_failed: bool,
    orm: Option<Layer>,
    groups: Vec<Layer>,
    store: TileStore,
    requests: HashMap<TileKey, Task<()>>,
    fetch_slots: Arc<Semaphore>,
    upload_slots: Arc<Semaphore>,
    drag: Option<Point<Pixels>>,
    pinch: Pinch,
    animation: Option<CameraAnimation>,
    idle: Option<Task<()>>,
    retry_wake: Option<(Instant, Task<()>)>,
    /// Tiles the last frame wants and has no image of, by layer, centre-out.
    backlog: Vec<TileKey>,
    rung: Rung,
    focus: FocusHandle,
    search: Entity<SearchBox>,
    renders: usize,
    painted: Vec<TileKey>,
    _search_events: Subscription,
}

impl EventEmitter<TileMapEvent> for TileMap {}

impl Focusable for TileMap {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TileMap {
    /// A map with no layers but `base`, at the saved view.
    pub fn new(
        services: MapServices,
        base: BaseMap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let camera = services.views.load().unwrap_or(DEFAULT_VIEW).camera();
        let geocoder = Arc::clone(&services.geocoder);
        let search = cx.new(|cx| SearchBox::new(geocoder, window, cx));
        let search_events = cx.subscribe(&search, |map: &mut Self, _, event, cx| match event {
            SearchBoxEvent::Go(destination) => map.go_to(destination, cx),
        });
        let mut map = Self {
            services,
            camera,
            bounds: Bounds::default(),
            scale: window.scale_factor(),
            base: BaseMap::None,
            base_layer: None,
            base_failed: false,
            orm: None,
            groups: Vec::new(),
            store: TileStore::new(decoded_budget(0)),
            requests: HashMap::new(),
            fetch_slots: Arc::new(Semaphore::new(MAX_FETCHES)),
            upload_slots: Arc::new(Semaphore::new(MAX_UPLOADS)),
            drag: None,
            pinch: Pinch::native(),
            animation: None,
            idle: None,
            retry_wake: None,
            backlog: Vec::new(),
            rung: Rung::L2,
            focus: cx.focus_handle(),
            search,
            renders: 0,
            painted: Vec::new(),
            _search_events: search_events,
        };
        map.camera.clamp(ZOOM_LIMITS);
        map.set_base(base, cx);
        let handle = cx.weak_entity();
        cx.set_global(OpenMap(handle));
        map
    }

    /// The open preview, if its window is still alive.
    #[must_use]
    pub fn current(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<OpenMap>()?.0.upgrade()
    }

    pub fn set_base(&mut self, base: BaseMap, cx: &mut Context<Self>) {
        if base == self.base {
            return;
        }
        self.drop_layer_tiles(LayerKey::Base);
        self.base_layer = base.layer();
        self.base = base;
        self.base_failed = false;
        cx.notify();
    }

    /// Shows or updates the rail overlay. New options give new tile URLs; the
    /// old tiles stay as fallback until the new ones arrive.
    pub fn set_orm(&mut self, orm: Option<OrmPreview>, cx: &mut Context<Self>) {
        let Some(orm) = orm else {
            self.orm = None;
            self.drop_layer_tiles(LayerKey::Orm);
            cx.notify();
            return;
        };
        let mut layer = Layer::orm(orm.port, &orm.style, &orm.query, orm.visible, ORM_OPACITY);
        if let Some(old) = &self.orm {
            layer.revision = old.revision;
            layer.previous_revision = old.previous_revision;
            if old.url != layer.url {
                layer.previous_revision = Some(old.revision);
                layer.revision = old.revision + 1;
            }
        }
        self.keep_revisions(&layer);
        self.orm = Some(layer);
        cx.notify();
    }

    /// Replaces the map sources, in draw order.
    pub fn set_groups(&mut self, groups: &[GroupTiles], cx: &mut Context<Self>) {
        let layers: Vec<Layer> = groups
            .iter()
            .map(|group| {
                let mut layer = Layer::group(group);
                if let Some(old) = self.groups.iter().find(|g| g.key == layer.key) {
                    layer.previous_revision = if old.revision == layer.revision {
                        old.previous_revision
                    } else {
                        Some(old.revision)
                    };
                }
                layer
            })
            .collect();
        let removed: Vec<LayerKey> = self
            .groups
            .iter()
            .map(|g| g.key)
            .filter(|key| !layers.iter().any(|l| l.key == *key))
            .collect();
        for key in removed {
            self.drop_layer_tiles(key);
        }
        for layer in &layers {
            self.keep_revisions(layer);
        }
        self.groups = layers;
        cx.notify();
    }

    /// Moves to `center` at `zoom`, animated unless the system asks for reduced motion.
    pub fn fly_to(&mut self, center: LngLat, zoom: f64, cx: &mut Context<Self>) {
        let mut to = Camera {
            center: project(center),
            zoom,
        };
        to.clamp(ZOOM_LIMITS);
        self.animate_to(to, cx);
    }

    /// Fits `bounds` into the view.
    pub fn fit_bounds(&mut self, bounds: LngLatBounds, cx: &mut Context<Self>) {
        let vp = self.viewport().unwrap_or(FALLBACK_VIEWPORT);
        let to = Camera::fit(bounds, vp, FIT_PADDING, ZOOM_LIMITS);
        self.animate_to(to, cx);
    }

    /// Moves the map content by `(dx, dy)` logical pixels, as a drag does.
    pub fn pan_by(&mut self, dx: f64, dy: f64, cx: &mut Context<Self>) {
        self.pan(dx, dy, cx);
    }

    /// Zooms by `delta` levels around the centre of the view.
    pub fn zoom_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.zoom_centre(delta, cx);
    }

    #[must_use]
    pub fn camera(&self) -> Camera {
        self.camera
    }

    /// The quality rung of the last frame.
    #[must_use]
    pub fn rung(&self) -> Rung {
        self.rung
    }

    /// Full BGRA cost of resident tiles, including those only on the GPU.
    #[must_use]
    pub fn decoded_bytes(&self) -> usize {
        self.store.used()
    }

    /// The tiles the last frame painted, by layer, revision, ratio and id.
    #[must_use]
    pub fn painted(&self) -> &[TileKey] {
        &self.painted
    }

    /// How many times the map has rendered.
    #[must_use]
    pub fn renders(&self) -> usize {
        self.renders
    }

    #[must_use]
    pub fn search_box(&self) -> &Entity<SearchBox> {
        &self.search
    }

    fn go_to(&mut self, destination: &Destination, cx: &mut Context<Self>) {
        match destination {
            Destination::Point { center, zoom } => self.fly_to(*center, *zoom, cx),
            Destination::Place {
                bounds: Some(bounds),
                ..
            } => self.fit_bounds(*bounds, cx),
            Destination::Place {
                center,
                bounds: None,
            } => self.fly_to(*center, PLACE_ZOOM, cx),
        }
    }

    fn animate_to(&mut self, to: Camera, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.animation = None;
            self.camera = to;
        } else {
            self.animation = Some(CameraAnimation {
                from: self.camera,
                to,
                start: Instant::now(),
                duration: FLY_DURATION,
            });
        }
        self.camera_moved(cx);
    }

    fn viewport(&self) -> Option<Viewport> {
        viewport_of(self.bounds)
    }

    /// The layers drawn this frame, bottom first.
    fn visible_layers(&self) -> Vec<Layer> {
        let base = self.base_layer.iter().filter(|_| !self.base_failed);
        base.chain(self.groups.iter())
            .chain(self.orm.iter())
            .filter(|l| l.visible)
            .cloned()
            .collect()
    }

    fn all_layers(&self) -> impl Iterator<Item = &Layer> {
        self.base_layer
            .iter()
            .chain(self.groups.iter())
            .chain(self.orm.iter())
    }

    fn layer(&self, key: LayerKey) -> Option<&Layer> {
        self.all_layers().find(|l| l.key == key)
    }

    fn drop_layer_tiles(&mut self, key: LayerKey) {
        for dropped in self.store.drop_revisions(key, &[]) {
            self.requests.remove(&dropped);
        }
        self.requests.retain(|k, _| k.layer != key);
    }

    /// Drops the layer's tiles from revisions it no longer draws.
    fn keep_revisions(&mut self, layer: &Layer) {
        let keep: Vec<u64> = std::iter::once(layer.revision)
            .chain(layer.previous_revision)
            .collect();
        for dropped in self.store.drop_revisions(layer.key, &keep) {
            self.requests.remove(&dropped);
        }
    }

    /// Plans this frame's draw lists at `bounds`, the map's bounds in this
    /// frame's layout, so a resize draws at the new size in the same frame.
    fn plan_at(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) -> Vec<LayerPaint> {
        self.bounds = bounds;
        let Some(vp) = self.viewport() else {
            return Vec::new();
        };
        let frame = self.plan_frame(vp, &self.visible_layers());
        self.store.pin_frame(
            &frame.painted,
            &frame.wanted,
            decoded_budget(frame.visible_bytes),
        );
        for cancelled in self.store.retain_wanted(&frame.wanted) {
            self.requests.remove(&cancelled);
        }
        self.rung = frame.rung;
        self.painted = frame.painted;
        self.backlog = frame.backlog;
        self.fetch_backlog(cx);
        frame.paints
    }

    /// The same plan serves both the window and a report picture. Only the
    /// window changes pins, cancels requests or starts new ones.
    fn plan_frame(&self, vp: Viewport, layers: &[Layer]) -> FramePlan {
        let demands: Vec<_> = layers.iter().map(Layer::demand).collect();
        let rung = choose_rung(&self.camera, vp, self.scale, &demands);
        let policy = rung.level_policy();
        let mut visible_bytes = 0;

        let mut paints = Vec::with_capacity(layers.len());
        let mut painted = Vec::new();
        let mut wanted = HashSet::new();
        let mut backlog = Vec::new();
        for (layer, demand) in layers.iter().zip(demands) {
            let Sampling {
                grid,
                ratio,
                tile_bytes,
            } = rung.sampling(demand);
            let mut cells = cover(&self.camera, vp, &grid, policy);
            if rung == Rung::L4 {
                cells.truncate(VISIBLE_BUDGET / layers.len() / tile_bytes);
            }
            let variants = layer.variants(ratio);
            let lookup = |id: TileId| {
                variants.iter().find_map(|&(revision, ratio)| {
                    let key = TileKey {
                        layer: layer.key,
                        revision,
                        ratio,
                        id,
                    };
                    self.store.image(&key).map(|tile| (key, tile))
                })
            };
            let ops = plan(&cells, |id| lookup(id).is_some(), MAX_ANCESTOR_DEPTH);
            let sprites = ops
                .iter()
                .filter_map(|op| {
                    let (key, tile) = lookup(op.tile)?;
                    painted.push(key);
                    let width = u32::try_from(tile.image.size().width.0).unwrap_or(0);
                    let image_rect = if width <= PACKED_MAX_PX {
                        bleed(op, width, self.scale)
                    } else {
                        op.image
                    };
                    Some(paint::Sprite {
                        clip: op.clip,
                        image: image_rect,
                        key,
                        tile: tile.image.clone(),
                        upload: tile.upload.clone(),
                    })
                })
                .collect();
            paints.push(sprites);

            for cell in &cells {
                let key = TileKey {
                    layer: layer.key,
                    revision: layer.revision,
                    ratio,
                    id: cell.id,
                };
                if !wanted.insert(key) {
                    continue;
                }
                visible_bytes += tile_bytes;
                if self.store.image(&key).is_none() {
                    backlog.push(key);
                }
            }
        }
        FramePlan {
            rung,
            paints,
            painted,
            wanted,
            backlog,
            visible_bytes,
        }
    }

    /// Starts the fetches of the last frame's backlog that are due and fit
    /// their layer's in-flight limit. It doesn't redraw: only an arriving
    /// tile changes the picture.
    fn fetch_backlog(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let mut next = None;
        for layer in self.visible_layers() {
            let in_flight = self
                .requests
                .keys()
                .filter(|k| k.layer == layer.key)
                .count();
            let room = layer.max_in_flight.saturating_sub(in_flight);
            let mut due: Vec<TileKey> = self
                .backlog
                .iter()
                .filter(|k| k.layer == layer.key && k.revision == layer.revision)
                .filter(|k| self.store.image(k).is_none() && self.store.needs_fetch(k, now))
                .take(room)
                .copied()
                .collect();
            // A saturated layer gets another pass when a request finishes.
            if due.len() < room {
                next = self
                    .backlog
                    .iter()
                    .filter(|key| key.layer == layer.key && key.revision == layer.revision)
                    .filter_map(|key| self.store.retry_at(key))
                    .filter(|at| *at > now)
                    .chain(next)
                    .min();
            }
            if layer.newest_first {
                // Send the farthest first so the centre renders first.
                due.reverse();
            }
            for key in due {
                self.request_tile(key, &layer, cx);
            }
        }
        self.wake_for_retry(next, now, cx);
    }

    fn request_tile(&mut self, key: TileKey, layer: &Layer, cx: &mut Context<Self>) {
        let request = TileRequest {
            layer: key.layer,
            id: key.id,
            ratio: key.ratio,
            url: layer.url.url(key.id, key.ratio),
            origin: layer.origin,
        };
        let edge = if key.ratio == 2 {
            layer.sharp_px.unwrap_or(layer.standard_px)
        } else {
            layer.standard_px
        };
        let source = self.services.tiles.clone();
        let fetch_slots = self.fetch_slots.clone();
        let upload_slots = self.upload_slots.clone();
        self.store.mark_pending(key);
        let task = cx.spawn(async move |this, cx| {
            let permit = fetch_slots
                .acquire_owned()
                .await
                .expect("fetch queue stays open");
            let outcome = match source.fetch(request).await {
                Ok(Fetched::Bytes(bytes)) => {
                    stage(bytes, edge, upload_slots, cx.background_executor())
                        .await
                        .map_or_else(Outcome::Failed, |(bytes, upload)| {
                            Outcome::Ready(bytes, upload)
                        })
                }
                Ok(Fetched::Empty) => Outcome::Empty,
                Ok(Fetched::Evicted) => Outcome::Evicted,
                Err(error) => Outcome::Failed(error),
            };
            drop(permit);
            this.update(cx, |map, cx| map.tile_finished(key, outcome, cx))
                .ok();
        });
        self.requests.insert(key, task);
    }

    fn tile_finished(&mut self, key: TileKey, outcome: Outcome, cx: &mut Context<Self>) {
        if self.requests.remove(&key).is_none() {
            return;
        }
        if let Outcome::Failed(error) = &outcome {
            if key.layer == LayerKey::Base && *error == TileError::Watermark {
                self.base_failed = true;
                cx.notify();
            }
            cx.emit(TileMapEvent::LayerError(key.layer, error.clone()));
        }
        let ready = matches!(outcome, Outcome::Ready(..));
        self.store
            .finish(key, outcome, cx.background_executor().now());
        if ready {
            self.drop_replaced(key);
            cx.notify();
        } else {
            self.fetch_backlog(cx);
        }
    }

    /// A miss can be shared by several clips of one fallback or repeated
    /// across frames. The slot owns one recovery until eviction or completion.
    fn restore_tile(&mut self, key: TileKey, cx: &mut Context<Self>) {
        let Some(tile) = self.store.image_mut(&key) else {
            return;
        };
        if tile.restoring.is_some() || tile.upload.is_some() {
            return;
        }
        let encoded = tile.encoded.clone();
        let upload_slots = self.upload_slots.clone();
        tile.restoring = Some(cx.spawn(async move |this, cx| {
            let result = stage(
                encoded,
                PACKED_MAX_PX,
                upload_slots,
                cx.background_executor(),
            )
            .await;
            this.update(cx, |map, cx| {
                let Some(tile) = map.store.image_mut(&key) else {
                    return;
                };
                match result {
                    Ok((_, upload)) => {
                        tile.restoring = None;
                        tile.upload = Some(Arc::new(upload));
                    }
                    Err(error) => {
                        map.store.fail_restore(key);
                        cx.emit(TileMapEvent::LayerError(key.layer, error));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Frees the previous revision's copies of a tile that just arrived.
    fn drop_replaced(&mut self, key: TileKey) {
        let Some(previous) = self.layer(key.layer).and_then(|l| l.previous_revision) else {
            return;
        };
        for ratio in [1, 2] {
            self.store.remove(&TileKey {
                revision: previous,
                ratio,
                ..key
            });
        }
    }

    fn wake_for_retry(&mut self, next: Option<Instant>, now: Instant, cx: &mut Context<Self>) {
        let Some(at) = next else {
            self.retry_wake = None;
            return;
        };
        if self
            .retry_wake
            .as_ref()
            .is_some_and(|(when, _)| *when == at)
        {
            return;
        }
        let wait = at.saturating_duration_since(now);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |map, cx| {
                map.retry_wake = None;
                map.fetch_backlog(cx);
            })
            .ok();
        });
        self.retry_wake = Some((at, task));
    }

    /// Marks the camera as moved: redraw now, and save it once it settles.
    fn camera_moved(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.idle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(IDLE_DELAY).await;
            this.update(cx, TileMap::camera_idle).ok();
        }));
    }

    fn camera_idle(&mut self, cx: &mut Context<Self>) {
        if self.animation.is_some() {
            self.camera_moved(cx);
            return;
        }
        self.idle = None;
        self.services.views.save(MapView::of(&self.camera));
        cx.emit(TileMapEvent::CameraIdle(self.camera));
    }

    fn step_animation(&mut self, window: &mut Window) {
        let Some(animation) = self.animation else {
            return;
        };
        let (camera, done) = animation.sample(Instant::now());
        self.camera = camera;
        if done {
            self.animation = None;
        } else {
            window.request_animation_frame();
        }
    }

    fn local(&self, position: Point<Pixels>) -> (f64, f64) {
        (
            f64::from(f32::from(position.x - self.bounds.origin.x)),
            f64::from(f32::from(position.y - self.bounds.origin.y)),
        )
    }

    fn zoom_at(&mut self, delta: f64, anchor: (f64, f64), cx: &mut Context<Self>) {
        let Some(vp) = self.viewport() else {
            return;
        };
        if delta == 0.0 {
            return;
        }
        self.animation = None;
        self.camera.zoom_around(vp, delta, anchor, ZOOM_LIMITS);
        self.camera_moved(cx);
    }

    fn zoom_centre(&mut self, delta: f64, cx: &mut Context<Self>) {
        let anchor = self
            .viewport()
            .map_or((0.0, 0.0), |vp| (vp.width / 2.0, vp.height / 2.0));
        self.zoom_at(delta, anchor, cx);
    }

    fn pan(&mut self, dx: f64, dy: f64, cx: &mut Context<Self>) {
        self.animation = None;
        self.camera.pan_by(dx, dy);
        self.camera.clamp(ZOOM_LIMITS);
        self.camera_moved(cx);
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if event.click_count == 2 {
            let delta = if event.modifiers.shift {
                -DOUBLE_CLICK_ZOOM
            } else {
                DOUBLE_CLICK_ZOOM
            };
            self.zoom_at(delta, self.local(event.position), cx);
            return;
        }
        self.drag = Some(event.position);
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(last) = self.drag else {
            return;
        };
        self.drag = Some(position);
        let delta = position - last;
        self.pan(
            f64::from(f32::from(delta.x)),
            f64::from(f32::from(delta.y)),
            cx,
        );
    }

    fn drag_end(&mut self) {
        self.drag = None;
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        self.zoom_at(scroll_zoom(event), self.local(event.position), cx);
    }

    fn pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        let delta = self.pinch.zoom(event);
        self.zoom_at(delta, self.local(event.position), cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "+" | "=" => self.zoom_centre(BUTTON_ZOOM, cx),
            "-" => self.zoom_centre(-BUTTON_ZOOM, cx),
            "left" => self.pan(KEY_PAN_PX, 0.0, cx),
            "right" => self.pan(-KEY_PAN_PX, 0.0, cx),
            "up" => self.pan(0.0, KEY_PAN_PX, cx),
            "down" => self.pan(0.0, -KEY_PAN_PX, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// Initial downloads and atlas misses share a FIFO. Keep the permit inside the
/// worker so even a cancelled decode counts until its allocations are gone.
async fn stage(
    bytes: impl Into<Arc<[u8]>> + Send + 'static,
    edge: u32,
    slots: Arc<Semaphore>,
    executor: &gpui::BackgroundExecutor,
) -> Result<(Arc<[u8]>, Upload), TileError> {
    let permit = slots
        .acquire_owned()
        .await
        .expect("upload queue stays open");
    executor
        .spawn(async move {
            let bytes = bytes.into();
            let pixels = decode(&bytes, edge)?;
            Ok((bytes, (pixels, permit)))
        })
        .await
}

/// The viewport of map bounds, `None` before the first layout.
fn viewport_of(bounds: Bounds<Pixels>) -> Option<Viewport> {
    let (w, h) = (
        f64::from(f32::from(bounds.size.width)),
        f64::from(f32::from(bounds.size.height)),
    );
    (w > 0.0 && h > 0.0).then_some(Viewport {
        width: w,
        height: h,
    })
}

/// A `Rect` in map-local logical pixels as window bounds.
fn to_bounds(rect: Rect, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        gpui::point(
            origin.x + gpui::px(rect.x as f32),
            origin.y + gpui::px(rect.y as f32),
        ),
        gpui::size(gpui::px(rect.w as f32), gpui::px(rect.h as f32)),
    )
}

#[cfg(test)]
mod tests;
