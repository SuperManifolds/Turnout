//! The seam between the map sources panel and the backend.
//!
//! [`SourcesBackend`] is everything the panel asks of the backend. The app
//! implements it over `turnout_backend`'s overlay operations (the facade maps
//! each method to the overlay function of the same purpose), and tests and the
//! example use [`super::FakeSources`]. The panel never sees the backend's own
//! types: [`SourcesSnapshot`] is the panel's read model, filled by the facade.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Instant;

/// A backend reply that arrives later. The future must not need a particular
/// runtime to be polled (the facade runs its work on its own runtime and
/// hands back a channel), because the panel awaits it on GPUI's executor.
pub type Reply<T> = Pin<Box<dyn Future<Output = Result<T, String>>>>;

/// What the panel needs from the backend. Edits return the state after saving.
pub trait SourcesBackend {
    /// The current map sources, with layer health and NIMBY Rails activity.
    fn snapshot(&self) -> SourcesSnapshot;

    /// Creates a map source named `name`, served on the next free group port.
    fn create_source(&self, name: String) -> Reply<SourcesSnapshot>;

    /// Stops a source's server and removes it with its layers.
    fn delete_source(&self, source: u32) -> Reply<SourcesSnapshot>;

    fn rename_source(&self, source: u32, name: String) -> Reply<SourcesSnapshot>;
    fn rename_layer(&self, source: u32, layer: u32, name: String) -> Reply<SourcesSnapshot>;

    /// Appends the layer to another source, which assigns its own layer id.
    fn transfer_layer(&self, source: u32, layer: u32, destination: u32) -> Reply<SourcesSnapshot>;

    /// Reconnects a file while preserving the layer and its display settings.
    fn relink_file(&self, source: u32, layer: u32, path: PathBuf) -> Reply<SourcesSnapshot>;

    /// Moves a source one place up or down the list.
    fn move_source(&self, source: u32, direction: Direction) -> Reply<SourcesSnapshot>;

    /// Shows or hides every layer of a source.
    fn set_source_visible(&self, source: u32, visible: bool) -> Reply<SourcesSnapshot>;

    /// Adds a layer to `source`, and only to that source.
    fn add_layer(&self, source: u32, layer: NewLayer) -> Reply<SourcesSnapshot>;

    /// Removes one layer from a source.
    fn remove_layer(&self, source: u32, layer: u32) -> Reply<SourcesSnapshot>;

    /// Shows or hides one layer.
    fn set_layer_visible(&self, source: u32, layer: u32, visible: bool) -> Reply<SourcesSnapshot>;

    /// Sets one layer's opacity, from 0.0 to 1.0.
    fn set_layer_opacity(&self, source: u32, layer: u32, opacity: f32) -> Reply<SourcesSnapshot>;

    /// Moves a layer one place up or down its source's list.
    fn move_layer(&self, source: u32, layer: u32, direction: Direction) -> Reply<SourcesSnapshot>;

    /// The maps a WMS, WMTS or `ArcGIS` server at `url` offers.
    fn list_service_maps(&self, kind: ServiceKind, url: String) -> Reply<Vec<ServiceMap>>;

    /// Starts the `CartoMetro` proxy if needed and lists its cities.
    fn cartometro_cities(&self) -> Reply<Vec<CartoMetroCity>>;
}

/// The panel's read model of every map source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourcesSnapshot {
    /// Served sources, in list order.
    pub sources: Vec<SourceInfo>,
    /// Stored sources this session can't serve (an unreadable entry, or a
    /// port held by another program). The backend keeps them in the store.
    pub held_sources: Vec<HeldEntry>,
    /// Changes that are live but have not reached disk.
    pub save_error: Option<String>,
    /// Which Apple layers can be added (they need an access key).
    pub apple: AppleAvailability,
}

impl SourcesSnapshot {
    /// The source with id `source`, if it's served.
    #[must_use]
    pub fn source(&self, source: u32) -> Option<&SourceInfo> {
        self.sources.iter().find(|s| s.id == source)
    }
}

/// One map source: one tile server, one source in NIMBY Rails.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceInfo {
    pub id: u32,
    pub name: String,
    /// The link NIMBY Rails loads, `http://127.0.0.1:<port>/tilejson.json`.
    pub tilejson_url: String,
    /// When NIMBY Rails last used this source (preview requests excluded).
    pub nimby: NimbyActivity,
    /// Layers in list order; [`Direction::Up`] moves one towards the start.
    pub layers: Vec<LayerInfo>,
    /// Stored layers of this source that couldn't be read. The backend writes
    /// them back unchanged on every save.
    pub held_layers: Vec<HeldEntry>,
}

/// One layer inside a source.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerInfo {
    pub id: u32,
    pub name: String,
    pub kind: LayerKind,
    pub visible: bool,
    /// From 0.0 to 1.0.
    pub opacity: f32,
    /// `[west, south, east, north]` in degrees.
    pub bbox: [f64; 4],
    /// Centre and zoom of a bundled `CartoMetro` map, including restored links.
    pub city_view: Option<([f64; 2], u32)>,
    /// Why the layer isn't drawing, if it isn't.
    pub problem: Option<LayerProblem>,
}

/// The stored layer kinds, as in the store's `kind` tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Kmz,
    Shp,
    GeoJson,
    Wms,
    ArcGis,
    Xyz,
    Wmts,
    Apple,
    Bing,
    MbTiles,
}

/// Why a layer can't draw, with what the backend knows about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerProblem {
    /// Requests to `host` fail (no connection, retries exhausted).
    Network { host: String },
    /// The server answered 403.
    Forbidden,
    /// The server answered 429.
    Throttled,
    /// The server answered with an error message instead of a tile.
    ServerMessage(String),
    /// Every request answered 404, so the link or the area is wrong.
    NoTilesHere,
    /// The layer's file is gone.
    FileMissing(PathBuf),
    /// The layer's file is there but can't be parsed.
    FileUnreadable(String),
}

/// What Turnout has seen NIMBY Rails do with a source's link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NimbyActivity {
    /// The source is editable but its fixed port is unavailable.
    WaitingForPort(u16),
    /// Nothing this run.
    NotSeen,
    /// The link's `TileJSON` was fetched, but no tiles yet.
    OpenedLink,
    /// Tiles were served, last at this moment.
    LoadedTiles { at: Instant },
    /// Recent tiles for NIMBY Rails failed.
    SomeFailed,
}

/// A stored entry the backend couldn't read and keeps as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldEntry {
    /// What it is and why it wasn't loaded, for the Details view.
    pub summary: String,
}

/// Which Apple Maps layers have the key and version they need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppleAvailability {
    pub map: bool,
    pub satellite: bool,
}

/// A layer to add. File layers are validated by the panel before they get here.
#[derive(Clone, Debug, PartialEq)]
pub enum NewLayer {
    /// KMZ, KML, Shapefile, `GeoJSON` or `MBTiles`, by extension.
    File {
        path: PathBuf,
    },
    /// A tile link with `{z}/{x}/{y}` or `{q}`; `CartoMetro` cities too.
    Xyz {
        url_template: String,
        name: String,
    },
    Wms {
        url: String,
        layer_name: String,
        name: String,
    },
    Wmts {
        url_template: String,
        name: String,
    },
    ArcGis {
        url: String,
        service_name: String,
        name: String,
    },
    Bing {
        url_template: String,
        name: String,
    },
    /// The facade builds the tile link from the stored Apple key.
    Apple {
        satellite: bool,
    },
}

/// Map servers whose maps have to be listed before one can be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceKind {
    Wms,
    Wmts,
    ArcGis,
}

/// One map a server offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceMap {
    /// What the backend adds: the WMS layer name, the WMTS tile link, or the
    /// `ArcGIS` service name.
    pub id: String,
    /// What the user reads.
    pub title: String,
}

/// One `CartoMetro` city served by Turnout's `CartoMetro` proxy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CartoMetroCity {
    pub name: String,
    /// `http://127.0.0.1:17972/<city>/{z}/{x}/{y}.png`.
    pub tile_url: String,
}

/// The seam with no servers behind it: no sources, and every change fails
/// with a reason. The app uses it until the backend facade implements the seam.
pub struct NoSources;

const NOT_SERVING: &str = "Turnout's tile servers aren't running, so map sources can't change.";

fn not_serving<T: 'static>() -> Reply<T> {
    Box::pin(std::future::ready(Err(NOT_SERVING.to_owned())))
}

impl SourcesBackend for NoSources {
    fn snapshot(&self) -> SourcesSnapshot {
        SourcesSnapshot::default()
    }

    fn create_source(&self, _: String) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn delete_source(&self, _: u32) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn rename_source(&self, _: u32, _: String) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn rename_layer(&self, _: u32, _: u32, _: String) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn transfer_layer(&self, _: u32, _: u32, _: u32) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn relink_file(&self, _: u32, _: u32, _: PathBuf) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn move_source(&self, _: u32, _: Direction) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn set_source_visible(&self, _: u32, _: bool) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn add_layer(&self, _: u32, _: NewLayer) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn remove_layer(&self, _: u32, _: u32) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn set_layer_visible(&self, _: u32, _: u32, _: bool) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn set_layer_opacity(&self, _: u32, _: u32, _: f32) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn move_layer(&self, _: u32, _: u32, _: Direction) -> Reply<SourcesSnapshot> {
        not_serving()
    }

    fn list_service_maps(&self, _: ServiceKind, _: String) -> Reply<Vec<ServiceMap>> {
        not_serving()
    }

    fn cartometro_cities(&self) -> Reply<Vec<CartoMetroCity>> {
        not_serving()
    }
}

/// A step in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}
