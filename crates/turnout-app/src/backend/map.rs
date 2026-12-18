//! The map's services on the facade, and [`Preview`]: what the main window's
//! map shows from the servers (the rail overlay and the map sources).

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use gpui_kit::{Context, Entity, Global};
use turnout_app::map::MapServices;
use turnout_app::map::disk_cache::{BASEMAP_CACHE_BYTES, DiskTileCache};
use turnout_app::map::http::HttpTileSource;
use turnout_app::map::layer::{GroupTiles, OrmPreview};
use turnout_app::map::search::Nominatim;
use turnout_app::map::view::{MapView, ViewStore};
use turnout_app::ui::settings::model::MapTheme;
use turnout_backend::overlay::{GroupInfo, LayerInfo};
use turnout_core::web_mercator::LngLatBounds;

use super::Facade;

/// The ORM style the preview draws, the one copied links use.
const ORM_STYLE: &str = "orm";

/// The app-wide [`Preview`].
pub(super) struct PreviewModel(pub Entity<Preview>);

impl Global for PreviewModel {}

/// The map's tile source, search and saved view over the backend's runtime.
/// `None` when an HTTP client can't be built.
pub(super) fn services(facade: &Facade) -> Option<MapServices> {
    let runtime = facade.handle();
    let cache = DiskTileCache::default_path()
        .and_then(|path| DiskTileCache::open(&path, BASEMAP_CACHE_BYTES).ok())
        .map(Arc::new);
    let tiles = HttpTileSource::new(runtime.clone(), cache)
        .inspect_err(|e| tracing::error!("the map's HTTP client: {e}"))
        .ok()?;
    let geocoder = Nominatim::new(runtime, None)
        .inspect_err(|e| tracing::error!("the map search's HTTP client: {e}"))
        .ok()?;
    Some(MapServices {
        tiles: Arc::new(tiles),
        geocoder: Arc::new(geocoder),
        views: Arc::new(facade.clone()),
    })
}

impl ViewStore for Facade {
    fn load(&self) -> Option<MapView> {
        let view = self.settings().map_view?;
        Some(MapView {
            lng: view.lng,
            lat: view.lat,
            zoom: view.zoom,
        })
    }

    fn save(&self, view: MapView) {
        let view = turnout_settings::MapView {
            lng: view.lng,
            lat: view.lat,
            zoom: view.zoom,
        };
        let backend = self.backend.clone();
        self.writes
            .camera(move || backend.set_map_view(view).map_err(|e| e.to_string()));
    }
}

/// What the map shows from the servers. The main window's map follows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    orm: Option<OrmPreview>,
    groups: Vec<GroupTiles>,
    theme: MapTheme,
}

impl Preview {
    /// The servers' state now.
    pub(super) fn read(facade: &Facade, cx: &gpui_kit::App) -> Self {
        let orm = facade.orm_port().map(|port| OrmPreview {
            port,
            style: ORM_STYLE.to_owned(),
            query: facade.orm_query().unwrap_or_default(),
            visible: turnout_app::ui::rail::state(cx)
                .is_none_or(|rail| rail.read(cx).preview_visible()),
        });
        Self {
            orm,
            groups: facade.overlay_status().groups.iter().map(group).collect(),
            theme: MapTheme::from_key(&facade.settings().map_theme),
        }
    }

    /// Re-reads the servers' state, telling observers only when it changed.
    pub(super) fn refresh(&mut self, facade: &Facade, cx: &mut Context<Self>) {
        let now = Self::read(facade, cx);
        if now != *self {
            *self = now;
            cx.notify();
        }
    }

    /// The rail overlay, `None` while it can't draw.
    pub fn orm(&self) -> Option<OrmPreview> {
        self.orm.clone()
    }

    /// The map sources, in draw order.
    pub fn groups(&self) -> &[GroupTiles] {
        &self.groups
    }

    /// Whether the base map is dark, given whether the system is.
    pub fn dark(&self, system_dark: bool) -> bool {
        match self.theme {
            MapTheme::System => system_dark,
            MapTheme::Light => false,
            MapTheme::Dark => true,
        }
    }
}

/// A map source as the map draws it: visible when any layer is, bounded by
/// its visible layers, and with a revision that changes whenever its layers
/// (order, visibility, opacity, source) do.
fn group(group: &GroupInfo) -> GroupTiles {
    let visible: Vec<&LayerInfo> = group.layers.iter().filter(|l| l.visible).collect();
    GroupTiles {
        id: group.id,
        tile_url: group.tile_url.clone(),
        bounds: bounds(&visible),
        revision: revision(&group.layers, group.generation),
        visible: !visible.is_empty(),
    }
}

/// The union of the layers' boxes, `None` for no layers.
fn bounds(layers: &[&LayerInfo]) -> Option<LngLatBounds> {
    layers
        .iter()
        .map(|layer| {
            let [west, south, east, north] = layer.bbox;
            LngLatBounds {
                west,
                south,
                east,
                north,
            }
        })
        .reduce(|a, b| LngLatBounds {
            west: a.west.min(b.west),
            south: a.south.min(b.south),
            east: a.east.max(b.east),
            north: a.north.max(b.north),
        })
}

fn revision(layers: &[LayerInfo], generation: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    generation.hash(&mut hasher);
    for layer in layers {
        layer.id.hash(&mut hasher);
        layer.visible.hash(&mut hasher);
        layer.opacity.to_bits().hash(&mut hasher);
        layer.source_url.hash(&mut hasher);
        // A repaired file keeps its layer id and has no source URL.
        matches!(
            layer.problem,
            Some(
                turnout_backend::tile_server::LayerProblem::FileMissing(_)
                    | turnout_backend::tile_server::LayerProblem::FileUnreadable(_)
            )
        )
        .hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use turnout_backend::tile_server::LayerKind;

    use super::*;

    fn layer(id: u32, visible: bool, bbox: [f64; 4]) -> LayerInfo {
        LayerInfo {
            id,
            name: format!("Layer {id}"),
            kind: LayerKind::Xyz,
            visible,
            opacity: 1.0,
            bbox,
            problem: None,
            source_url: Some("https://tiles.example.com/{z}/{x}/{y}.png".to_owned()),
        }
    }

    #[test]
    fn repairing_a_file_invalidates_the_preview() {
        let mut file = layer(1, true, [10., 59., 11., 60.]);
        file.source_url = None;
        file.kind = LayerKind::GeoJson;
        file.problem = Some(turnout_backend::tile_server::LayerProblem::FileMissing(
            "stations.geojson".into(),
        ));
        let missing = revision(std::slice::from_ref(&file), 0);
        file.problem = None;
        assert_ne!(missing, revision(&[file], 0));
    }

    fn info(layers: Vec<LayerInfo>) -> GroupInfo {
        GroupInfo {
            id: 1,
            held_layer_count: 0,
            generation: 0,
            name: "Tracing".to_owned(),
            tile_url: "http://127.0.0.1:18854/{z}/{x}/{y}".to_owned(),
            tilejson_url: "http://127.0.0.1:18854/tilejson.json".to_owned(),
            layers,
        }
    }

    #[test]
    fn a_source_is_bounded_by_its_visible_layers() {
        let tiles = group(&info(vec![
            layer(1, true, [5.0, 50.0, 6.0, 51.0]),
            layer(2, true, [7.0, 49.0, 8.0, 50.5]),
            layer(3, false, [-180.0, -85.0, 180.0, 85.0]),
        ]));
        assert!(tiles.visible);
        assert_eq!(
            tiles.bounds,
            Some(LngLatBounds {
                west: 5.0,
                south: 49.0,
                east: 8.0,
                north: 51.0,
            })
        );
        let hidden = group(&info(vec![layer(1, false, [5.0, 50.0, 6.0, 51.0])]));
        assert!(!hidden.visible);
        assert_eq!(hidden.bounds, None);
    }

    #[test]
    fn a_runtime_apple_refresh_invalidates_the_group_preview() {
        let mut apple = layer(1, true, [5.0, 50.0, 6.0, 51.0]);
        apple.kind = LayerKind::Apple;
        apple.source_url = None;
        let mut source = info(vec![apple]);
        let first = group(&source).revision;
        source.generation += 1;
        assert_ne!(group(&source).revision, first);
    }

    #[test]
    fn the_revision_follows_what_the_tiles_show() {
        let layers = vec![
            layer(1, true, [5.0, 50.0, 6.0, 51.0]),
            layer(2, true, [5.0, 50.0, 6.0, 51.0]),
        ];
        let base = group(&info(layers.clone())).revision;
        assert_eq!(group(&info(layers.clone())).revision, base);
        let mut faded = layers.clone();
        faded[0].opacity = 0.5;
        assert_ne!(group(&info(faded)).revision, base);
        let reordered = vec![layers[1].clone(), layers[0].clone()];
        assert_ne!(group(&info(reordered)).revision, base);
        let mut hidden = layers;
        hidden[1].visible = false;
        assert_ne!(group(&info(hidden)).revision, base);
    }

    #[test]
    fn the_map_theme_picks_the_base_map() {
        let preview = |theme| Preview {
            orm: None,
            groups: Vec::new(),
            theme,
        };
        assert!(preview(MapTheme::System).dark(true));
        assert!(!preview(MapTheme::System).dark(false));
        assert!(preview(MapTheme::Dark).dark(false));
        assert!(!preview(MapTheme::Light).dark(true));
    }
}
