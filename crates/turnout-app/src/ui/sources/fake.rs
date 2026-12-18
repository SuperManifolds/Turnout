//! An in-memory [`SourcesBackend`] for tests and the driver's demo data. It
//! applies every change to its own snapshot and records each call.

use std::cell::RefCell;
use std::future::ready;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::backend::{
    AppleAvailability, CartoMetroCity, Direction, HeldEntry, LayerInfo, LayerKind, LayerProblem,
    NewLayer, NimbyActivity, Reply, ServiceKind, ServiceMap, SourceInfo, SourcesBackend,
    SourcesSnapshot,
};

/// Group `id` serves on this port plus `id`, as real groups do.
const GROUP_PORT_BASE: u32 = 17853;
/// The area new fake layers cover, `[west, south, east, north]`.
const WORLD: [f64; 4] = [-180.0, -85.0, 180.0, 85.0];

/// A call the panel made, with its arguments.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    CreateSource(String),
    DeleteSource(u32),
    RenameSource(u32, String),
    RenameLayer(u32, u32, String),
    TransferLayer(u32, u32, u32),
    RelinkFile(u32, u32, PathBuf),
    MoveSource(u32, Direction),
    SetSourceVisible(u32, bool),
    AddLayer(u32, NewLayer),
    RemoveLayer(u32, u32),
    SetLayerVisible(u32, u32, bool),
    SetLayerOpacity(u32, u32, f32),
    MoveLayer(u32, u32, Direction),
    ListServiceMaps(ServiceKind, String),
    CartoMetroCities,
}

/// The fake backend. Interior mutability, because the panel holds it shared.
#[derive(Default)]
pub struct FakeSources {
    snapshot: RefCell<SourcesSnapshot>,
    calls: RefCell<Vec<Call>>,
    service_maps: Vec<ServiceMap>,
    cities: Vec<CartoMetroCity>,
    pub delay_add: bool,
}

impl FakeSources {
    #[must_use]
    pub fn new(snapshot: SourcesSnapshot) -> Self {
        Self {
            snapshot: RefCell::new(snapshot),
            ..Self::default()
        }
    }

    /// The maps every WMS, WMTS or `ArcGIS` link lists.
    #[must_use]
    pub fn with_service_maps(mut self, maps: Vec<ServiceMap>) -> Self {
        self.service_maps = maps;
        self
    }

    /// The `CartoMetro` cities.
    #[must_use]
    pub fn with_cities(mut self, cities: Vec<CartoMetroCity>) -> Self {
        self.cities = cities;
        self
    }

    /// Every call so far, oldest first.
    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }

    fn record(&self, call: Call) {
        self.calls.borrow_mut().push(call);
    }

    /// Applies `change` to the snapshot and returns the result.
    fn change(&self, change: impl FnOnce(&mut SourcesSnapshot)) -> SourcesSnapshot {
        let mut snapshot = self.snapshot.borrow_mut();
        change(&mut snapshot);
        snapshot.clone()
    }

    fn change_source(&self, source: u32, change: impl FnOnce(&mut SourceInfo)) -> SourcesSnapshot {
        self.change(|snapshot| {
            if let Some(s) = snapshot.sources.iter_mut().find(|s| s.id == source) {
                change(s);
            }
        })
    }

    fn change_layer(
        &self,
        source: u32,
        layer: u32,
        change: impl FnOnce(&mut LayerInfo),
    ) -> SourcesSnapshot {
        self.change_source(source, |s| {
            if let Some(l) = s.layers.iter_mut().find(|l| l.id == layer) {
                change(l);
            }
        })
    }
}

fn reply<T: 'static>(value: T) -> Reply<T> {
    Box::pin(ready(Ok(value)))
}

/// Moves the item at `index` one place in `direction`, if there is room.
fn step<T>(items: &mut [T], index: usize, direction: Direction) {
    match direction {
        Direction::Up if index > 0 => items.swap(index, index - 1),
        Direction::Down if index + 1 < items.len() => items.swap(index, index + 1),
        _ => {}
    }
}

/// The name and kind the fake gives a new layer.
fn describe(layer: &NewLayer) -> (String, LayerKind) {
    match layer {
        NewLayer::File { path } => (
            path.file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
            LayerKind::Kmz,
        ),
        NewLayer::Xyz { name, .. } => (name.clone(), LayerKind::Xyz),
        NewLayer::Wms { name, .. } => (name.clone(), LayerKind::Wms),
        NewLayer::Wmts { name, .. } => (name.clone(), LayerKind::Wmts),
        NewLayer::ArcGis { name, .. } => (name.clone(), LayerKind::ArcGis),
        NewLayer::Bing { name, .. } => (name.clone(), LayerKind::Bing),
        NewLayer::Apple { satellite: true } => ("Apple Satellite".into(), LayerKind::Apple),
        NewLayer::Apple { satellite: false } => ("Apple Maps".into(), LayerKind::Apple),
    }
}

impl SourcesBackend for FakeSources {
    fn snapshot(&self) -> SourcesSnapshot {
        self.snapshot.borrow().clone()
    }

    fn create_source(&self, name: String) -> Reply<SourcesSnapshot> {
        self.record(Call::CreateSource(name.clone()));
        reply(self.change(|snapshot| {
            let id = snapshot.sources.iter().map(|s| s.id + 1).max().unwrap_or(1);
            snapshot.sources.push(SourceInfo {
                id,
                name,
                tilejson_url: format!("http://127.0.0.1:{}/tilejson.json", GROUP_PORT_BASE + id),
                nimby: NimbyActivity::NotSeen,
                layers: Vec::new(),
                held_layers: Vec::new(),
            });
        }))
    }

    fn delete_source(&self, source: u32) -> Reply<SourcesSnapshot> {
        self.record(Call::DeleteSource(source));
        reply(self.change(|snapshot| snapshot.sources.retain(|s| s.id != source)))
    }

    fn rename_source(&self, source: u32, name: String) -> Reply<SourcesSnapshot> {
        self.record(Call::RenameSource(source, name.clone()));
        reply(self.change_source(source, |s| s.name = name))
    }

    fn rename_layer(&self, source: u32, layer: u32, name: String) -> Reply<SourcesSnapshot> {
        self.record(Call::RenameLayer(source, layer, name.clone()));
        reply(self.change_layer(source, layer, |l| l.name = name))
    }

    fn transfer_layer(&self, source: u32, layer: u32, destination: u32) -> Reply<SourcesSnapshot> {
        self.record(Call::TransferLayer(source, layer, destination));
        let mut snapshot = self.snapshot.borrow_mut();
        let result = (|| {
            let mut moved = snapshot
                .source(source)
                .and_then(|s| s.layers.iter().find(|l| l.id == layer))
                .cloned()
                .ok_or("Map not found")?;
            let dest = snapshot
                .sources
                .iter_mut()
                .find(|s| s.id == destination)
                .ok_or("Destination not found")?;
            moved.id = dest.layers.iter().map(|l| l.id + 1).max().unwrap_or(0);
            dest.layers.push(moved);
            if let Some(from) = snapshot.sources.iter_mut().find(|s| s.id == source) {
                from.layers.retain(|l| l.id != layer);
            }
            Ok(snapshot.clone())
        })();
        Box::pin(ready(result))
    }

    fn relink_file(&self, source: u32, layer: u32, path: PathBuf) -> Reply<SourcesSnapshot> {
        self.record(Call::RelinkFile(source, layer, path));
        reply(self.change_layer(source, layer, |l| l.problem = None))
    }

    fn move_source(&self, source: u32, direction: Direction) -> Reply<SourcesSnapshot> {
        self.record(Call::MoveSource(source, direction));
        reply(self.change(|snapshot| {
            if let Some(index) = snapshot.sources.iter().position(|s| s.id == source) {
                step(&mut snapshot.sources, index, direction);
            }
        }))
    }

    fn set_source_visible(&self, source: u32, visible: bool) -> Reply<SourcesSnapshot> {
        self.record(Call::SetSourceVisible(source, visible));
        reply(self.change_source(source, |s| {
            s.layers.iter_mut().for_each(|l| l.visible = visible);
        }))
    }

    fn add_layer(&self, source: u32, layer: NewLayer) -> Reply<SourcesSnapshot> {
        self.record(Call::AddLayer(source, layer.clone()));
        if self.delay_add {
            return Box::pin(std::future::pending());
        }
        let (name, kind) = describe(&layer);
        reply(self.change_source(source, |s| {
            let id = s.layers.iter().map(|l| l.id + 1).max().unwrap_or(0);
            s.layers.push(LayerInfo {
                id,
                name,
                kind,
                visible: true,
                opacity: 1.0,
                bbox: WORLD,
                problem: None,
            });
        }))
    }

    fn remove_layer(&self, source: u32, layer: u32) -> Reply<SourcesSnapshot> {
        self.record(Call::RemoveLayer(source, layer));
        reply(self.change_source(source, |s| s.layers.retain(|l| l.id != layer)))
    }

    fn set_layer_visible(&self, source: u32, layer: u32, visible: bool) -> Reply<SourcesSnapshot> {
        self.record(Call::SetLayerVisible(source, layer, visible));
        reply(self.change_layer(source, layer, |l| l.visible = visible))
    }

    fn set_layer_opacity(&self, source: u32, layer: u32, opacity: f32) -> Reply<SourcesSnapshot> {
        self.record(Call::SetLayerOpacity(source, layer, opacity));
        reply(self.change_layer(source, layer, |l| l.opacity = opacity))
    }

    fn move_layer(&self, source: u32, layer: u32, direction: Direction) -> Reply<SourcesSnapshot> {
        self.record(Call::MoveLayer(source, layer, direction));
        reply(self.change_source(source, |s| {
            if let Some(index) = s.layers.iter().position(|l| l.id == layer) {
                step(&mut s.layers, index, direction);
            }
        }))
    }

    fn list_service_maps(&self, kind: ServiceKind, url: String) -> Reply<Vec<ServiceMap>> {
        self.record(Call::ListServiceMaps(kind, url));
        reply(self.service_maps.clone())
    }

    fn cartometro_cities(&self) -> Reply<Vec<CartoMetroCity>> {
        self.record(Call::CartoMetroCities);
        reply(self.cities.clone())
    }
}

/// The area the demo layers cover, around Oslo.
const OSLO: [f64; 4] = [10.6, 59.8, 10.9, 60.0];
const DEMO_SEEN_AGO: Duration = Duration::from_secs(120);

fn demo_layer(
    id: u32,
    name: &str,
    kind: LayerKind,
    opacity: f32,
    problem: Option<LayerProblem>,
) -> LayerInfo {
    LayerInfo {
        id,
        name: name.into(),
        kind,
        visible: true,
        opacity,
        bbox: OSLO,
        problem,
    }
}

fn demo_source(id: u32, name: &str, nimby: NimbyActivity, layers: Vec<LayerInfo>) -> SourceInfo {
    SourceInfo {
        id,
        name: name.into(),
        tilejson_url: format!("http://127.0.0.1:{}/tilejson.json", GROUP_PORT_BASE + id),
        nimby,
        layers,
        held_layers: Vec::new(),
    }
}

/// Sample sources in every state the panel shows: each NIMBY Rails status,
/// each layer kind, each layer problem, a kept unreadable layer and an empty
/// source. The Add dialog lists one WMS map and two `CartoMetro` cities.
#[must_use]
pub fn demo() -> FakeSources {
    let seen = Instant::now()
        .checked_sub(DEMO_SEEN_AGO)
        .map_or(NimbyActivity::NotSeen, |at| NimbyActivity::LoadedTiles {
            at,
        });
    let tracing = demo_source(
        1,
        "Tracing maps",
        seen,
        vec![
            demo_layer(0, "1920s survey", LayerKind::Kmz, 0.8, None),
            demo_layer(
                1,
                "Station plans",
                LayerKind::GeoJson,
                1.0,
                Some(LayerProblem::FileMissing(PathBuf::from(
                    "/Users/ada/Maps/station-plans.geojson",
                ))),
            ),
            demo_layer(2, "Track centrelines", LayerKind::Shp, 1.0, None),
            demo_layer(
                3,
                "Scanned atlas",
                LayerKind::MbTiles,
                1.0,
                Some(LayerProblem::FileUnreadable("no tiles table".into())),
            ),
        ],
    );
    let mut county = demo_source(
        2,
        "County maps",
        NimbyActivity::SomeFailed,
        vec![
            demo_layer(
                0,
                "Topographic map",
                LayerKind::Wms,
                1.0,
                Some(LayerProblem::Network {
                    host: "wms.geonorge.no".into(),
                }),
            ),
            demo_layer(
                1,
                "Land use",
                LayerKind::ArcGis,
                0.7,
                Some(LayerProblem::ServerMessage {
                    cause: "Map service unavailable".into(),
                    detail: "HTTP 503 Service Unavailable".into(),
                }),
            ),
            demo_layer(
                2,
                "Orthophoto 1950",
                LayerKind::Wmts,
                1.0,
                Some(LayerProblem::NoTilesHere),
            ),
        ],
    );
    county.held_layers = vec![HeldEntry {
        summary: "A layer of kind \"vectorTiles\", saved by a newer Turnout".into(),
    }];
    let aerial = demo_source(
        3,
        "Aerial photos",
        NimbyActivity::OpenedLink,
        vec![
            demo_layer(0, "Bing Aerial", LayerKind::Bing, 0.6, None),
            demo_layer(
                1,
                "Apple Satellite",
                LayerKind::Apple,
                1.0,
                Some(LayerProblem::Forbidden),
            ),
            demo_layer(
                2,
                "tiles.example.com",
                LayerKind::Xyz,
                1.0,
                Some(LayerProblem::Throttled),
            ),
        ],
    );
    let empty = demo_source(4, "Map source 4", NimbyActivity::NotSeen, Vec::new());
    FakeSources::new(SourcesSnapshot {
        sources: vec![tracing, county, aerial, empty],
        held_sources: Vec::new(),
        save_error: None,
        apple: AppleAvailability {
            map: true,
            satellite: false,
        },
    })
    .with_service_maps(vec![ServiceMap {
        id: "topo4".into(),
        title: "Topographic map".into(),
    }])
    .with_cities(
        ["Oslo", "Paris"]
            .iter()
            .map(|name| CartoMetroCity {
                name: (*name).into(),
                tile_url: format!(
                    "http://127.0.0.1:17972/{}/{{z}}/{{x}}/{{y}}.png",
                    name.to_lowercase()
                ),
            })
            .collect(),
    )
}
