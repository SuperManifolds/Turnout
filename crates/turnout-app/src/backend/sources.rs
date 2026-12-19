//! The map sources panel's seam on the facade: the overlay groups as the
//! panel's read model, and each change mapped to the overlay operation of the
//! same purpose.

use std::future::Future;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use turnout_app::ui::sources::backend::{
    AppleAvailability, CartoMetroCity, Direction, HeldEntry, LayerInfo, LayerKind, LayerProblem,
    NewLayer, NimbyActivity, ServiceKind, ServiceMap, SourceInfo, SourcesBackend, SourcesSnapshot,
};
use turnout_backend::TemplateKind;
use turnout_backend::activity::{SourceActivity, SourceKey};
use turnout_backend::error::CommandResult;
use turnout_backend::overlay::{GroupInfo, OverlayStatus};
use turnout_backend::tile_server;

use super::Facade;

/// Names of the Apple layers the panel adds.
const APPLE_MAP_NAME: &str = "Apple Maps";
const APPLE_SATELLITE_NAME: &str = "Apple satellite";

/// A reply the panel awaits on GPUI's executor. The facade's futures run on
/// its own runtime, so polling them needs no tokio context.
type Reply<T> = turnout_app::ui::sources::backend::Reply<T>;

impl SourcesBackend for Facade {
    fn snapshot(&self) -> SourcesSnapshot {
        snapshot(self, &self.overlay_status())
    }

    fn create_source(&self, name: String) -> Reply<SourcesSnapshot> {
        self.changed(self.create_group(name))
    }

    fn delete_source(&self, source: u32) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.remove_group(source)))
    }

    fn rename_source(&self, source: u32, name: String) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.rename_group(source, name)))
    }

    fn rename_layer(&self, source: u32, layer: u32, name: String) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.rename_layer(source, layer, name)))
    }

    fn transfer_layer(&self, source: u32, layer: u32, destination: u32) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| backend.move_layer(layer, source, destination))
    }

    fn relink_file(&self, source: u32, layer: u32, path: PathBuf) -> Reply<SourcesSnapshot> {
        self.changed(turnout_backend::Backend::relink_file(
            self, source, layer, path,
        ))
    }

    fn move_source(&self, source: u32, direction: Direction) -> Reply<SourcesSnapshot> {
        self.write_overlay(
            move |backend| Ok(backend.reorder_group(source, direction_of(direction))),
        )
    }

    fn set_source_visible(&self, source: u32, visible: bool) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.set_group_visible(source, visible)))
    }

    fn add_layer(&self, source: u32, layer: NewLayer) -> Reply<SourcesSnapshot> {
        let group = Some(source);
        match layer {
            NewLayer::File { path } => self.changed(self.add_overlay_file(path, group)),
            NewLayer::Xyz { url_template, name } => {
                self.changed(self.add_xyz_layer(url_template, name, group, TemplateKind::Xyz))
            }
            NewLayer::Wms {
                url,
                layer_name,
                name,
            } => self.changed(self.add_wms_layer(url, layer_name, name, group)),
            NewLayer::Wmts { url_template, name } => {
                self.changed(self.add_xyz_layer(url_template, name, group, TemplateKind::Wmts))
            }
            NewLayer::ArcGis {
                url,
                service_name,
                name,
            } => self.changed(self.add_arcgis_layer(url, service_name, name, group)),
            NewLayer::Bing { url_template, name } => {
                self.changed(self.add_xyz_layer(url_template, name, group, TemplateKind::Bing))
            }
            NewLayer::Apple { satellite } => self.add_apple_layer(satellite, group),
        }
    }

    fn remove_layer(&self, source: u32, layer: u32) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.remove_layer(source, layer)))
    }

    fn set_layer_visible(&self, source: u32, layer: u32, visible: bool) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.set_layer_visible(source, layer, visible)))
    }

    fn set_layer_opacity(&self, source: u32, layer: u32, opacity: f32) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| Ok(backend.set_layer_opacity(source, layer, opacity)))
    }

    fn move_layer(&self, source: u32, layer: u32, direction: Direction) -> Reply<SourcesSnapshot> {
        self.write_overlay(move |backend| {
            Ok(backend.reorder_layer(source, layer, direction_of(direction)))
        })
    }

    fn list_service_maps(&self, kind: ServiceKind, url: String) -> Reply<Vec<ServiceMap>> {
        match kind {
            ServiceKind::Wms => reply(self.fetch_wms_layers(url), |layers| {
                layers
                    .into_iter()
                    .map(|layer| ServiceMap {
                        id: layer.name,
                        title: layer.title,
                    })
                    .collect()
            }),
            ServiceKind::Wmts => reply(self.fetch_wmts_layers(url), |layers| {
                layers
                    .into_iter()
                    .map(|layer| ServiceMap {
                        id: layer.tile_url,
                        title: layer.title,
                    })
                    .collect()
            }),
            ServiceKind::ArcGis => reply(self.fetch_arcgis_services(url), |services| {
                services
                    .into_iter()
                    .map(|service| ServiceMap {
                        title: service.name.clone(),
                        id: service.name,
                    })
                    .collect()
            }),
        }
    }

    fn cartometro_cities(&self) -> Reply<Vec<CartoMetroCity>> {
        reply(self.start_cartometro(), |info| {
            info.cities
                .into_iter()
                .map(|city| CartoMetroCity {
                    name: city.name,
                    tile_url: city.tile_url,
                })
                .collect()
        })
    }
}

impl Facade {
    fn write_overlay(
        &self,
        change: impl FnOnce(&turnout_backend::Backend) -> CommandResult<OverlayStatus> + Send + 'static,
    ) -> Reply<SourcesSnapshot> {
        let facade = self.clone();
        self.writes.enqueue(move || {
            let status = change(&facade).map_err(|error| error.to_string())?;
            Ok(snapshot(&facade, &status))
        })
    }

    /// The snapshot after `change`, read once it is done.
    fn changed(
        &self,
        change: impl Future<Output = CommandResult<OverlayStatus>> + 'static,
    ) -> Reply<SourcesSnapshot> {
        let facade = self.clone();
        Box::pin(async move {
            let status = change.await.map_err(|e| e.to_string())?;
            Ok(snapshot(&facade, &status))
        })
    }

    /// Adds an Apple layer built from the stored access key and version.
    fn add_apple_layer(&self, satellite: bool, group: Option<u32>) -> Reply<SourcesSnapshot> {
        let settings = self.settings();
        let version = if satellite {
            settings.apple_sat_version
        } else {
            settings.apple_map_version
        };
        let (Some(key), Some(version)) = (settings.apple_access_key, version) else {
            return Box::pin(std::future::ready(Err(
                "Apple Maps needs an access key. Add one in Settings > Apple Maps.".to_owned(),
            )));
        };
        let url = turnout_core::geo::apple_tile_url(&key, &version, satellite);
        let name = if satellite {
            APPLE_SATELLITE_NAME
        } else {
            APPLE_MAP_NAME
        };
        self.changed(self.add_xyz_layer(url, name.to_owned(), group, TemplateKind::Apple))
    }
}

/// `work`'s result as the panel's reply, its value mapped by `map`.
fn reply<T, U: 'static>(
    work: impl Future<Output = CommandResult<T>> + 'static,
    map: impl FnOnce(T) -> U + 'static,
) -> Reply<U> {
    Box::pin(async move { work.await.map(map).map_err(|e| e.to_string()) })
}

fn direction_of(direction: Direction) -> turnout_backend::Direction {
    match direction {
        Direction::Up => turnout_backend::Direction::Up,
        Direction::Down => turnout_backend::Direction::Down,
    }
}

/// The panel's read model of `status`, with each source's NIMBY Rails
/// activity, the groups this run couldn't serve, and which Apple layers can be
/// added.
fn snapshot(facade: &Facade, status: &OverlayStatus) -> SourcesSnapshot {
    let activity = facade.nimby_activity();
    let mut sources: Vec<_> = status
        .groups
        .iter()
        .map(|group| source(group, &activity))
        .collect();
    for waiting in &status.waiting {
        let mut card = source(&waiting.group, &activity);
        card.nimby = NimbyActivity::WaitingForPort(waiting.port);
        sources.insert(waiting.index, card);
    }
    let held_sources = held_entries("Map source", status.held_group_count).collect();
    SourcesSnapshot {
        sources,
        held_sources,
        save_error: status.save_error.clone(),
        apple: apple(&facade.settings()),
    }
}

fn held_entries(kind: &'static str, count: usize) -> impl Iterator<Item = HeldEntry> {
    (1..=count).map(move |index| HeldEntry {
        summary: format!(
            "{kind} {index} of {count}: this version of Turnout can't read the saved format."
        ),
    })
}

fn source(group: &GroupInfo, activity: &[SourceActivity]) -> SourceInfo {
    let seen = activity
        .iter()
        .find(|a| a.source == SourceKey::Group { id: group.id });
    SourceInfo {
        id: group.id,
        name: group.name.clone(),
        tilejson_url: group.tilejson_url.clone(),
        nimby: seen.map_or(NimbyActivity::NotSeen, nimby),
        layers: group.layers.iter().map(layer).collect(),
        held_layers: held_entries("Map", group.held_layer_count).collect(),
    }
}

fn layer(layer: &turnout_backend::overlay::LayerInfo) -> LayerInfo {
    LayerInfo {
        id: layer.id,
        name: layer.name.clone(),
        kind: kind(layer.kind),
        visible: layer.visible,
        opacity: layer.opacity,
        bbox: layer.bbox,
        city_view: layer
            .source_url
            .as_deref()
            .and_then(turnout_backend::cartometro::city_view),
        problem: layer
            .problem
            .clone()
            .map(|p| problem(p, layer.source_url.as_deref())),
    }
}

fn kind(kind: tile_server::LayerKind) -> LayerKind {
    match kind {
        tile_server::LayerKind::Kmz => LayerKind::Kmz,
        tile_server::LayerKind::Shp => LayerKind::Shp,
        tile_server::LayerKind::GeoJson => LayerKind::GeoJson,
        tile_server::LayerKind::Wms => LayerKind::Wms,
        tile_server::LayerKind::ArcGis => LayerKind::ArcGis,
        tile_server::LayerKind::Xyz => LayerKind::Xyz,
        tile_server::LayerKind::Wmts => LayerKind::Wmts,
        tile_server::LayerKind::Apple => LayerKind::Apple,
        tile_server::LayerKind::Bing => LayerKind::Bing,
        tile_server::LayerKind::MbTiles => LayerKind::MbTiles,
    }
}

/// The panel's problem for the backend's, naming the host a network problem
/// is about when the layer has a source URL.
fn problem(problem: tile_server::LayerProblem, source_url: Option<&str>) -> LayerProblem {
    match problem {
        tile_server::LayerProblem::Network => LayerProblem::Network {
            host: source_url.map_or_else(String::new, host),
        },
        tile_server::LayerProblem::Forbidden => LayerProblem::Forbidden,
        tile_server::LayerProblem::Throttled => LayerProblem::Throttled,
        tile_server::LayerProblem::ServerMessage(message) => LayerProblem::ServerMessage(message),
        tile_server::LayerProblem::NoTilesHere => LayerProblem::NoTilesHere,
        tile_server::LayerProblem::FileMissing(path) => LayerProblem::FileMissing(path),
        tile_server::LayerProblem::FileUnreadable(reason) => LayerProblem::FileUnreadable(reason),
    }
}

/// The host of `url`, or `url` itself when it has no `scheme://host` part.
fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .to_owned()
}

/// What NIMBY Rails last did with a source.
fn nimby(activity: &SourceActivity) -> NimbyActivity {
    match (activity.last_tile, activity.last_tilejson) {
        (Some(tile), _) => NimbyActivity::LoadedTiles { at: instant(tile) },
        (None, Some(_)) => NimbyActivity::OpenedLink,
        (None, None) => NimbyActivity::NotSeen,
    }
}

/// `time` on the monotonic clock, measured from one fixed pair of readings so
/// the same wall-clock time always gives the same instant.
fn instant(time: SystemTime) -> Instant {
    static ANCHOR: std::sync::OnceLock<(Instant, SystemTime)> = std::sync::OnceLock::new();
    let (anchor, anchor_wall) = *ANCHOR.get_or_init(|| (Instant::now(), SystemTime::now()));
    match anchor_wall.duration_since(time) {
        Ok(ago) => anchor.checked_sub(ago).unwrap_or(anchor),
        Err(ahead) => anchor + ahead.duration(),
    }
}

fn apple(settings: &turnout_settings::Settings) -> AppleAvailability {
    let key = settings.apple_access_key.is_some();
    AppleAvailability {
        map: key && settings.apple_map_version.is_some(),
        satellite: key && settings.apple_sat_version.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_restored_source_with_only_held_layers_is_not_empty() {
        let group = GroupInfo {
            id: 3,
            name: "County maps".into(),
            tile_url: "http://127.0.0.1:17856/{z}/{x}/{y}".into(),
            tilejson_url: "http://127.0.0.1:17856/tilejson.json".into(),
            layers: Vec::new(),
            generation: 0,
            held_layer_count: 2,
        };
        let source = source(&group, &[]);
        assert_eq!(source.held_layers.len(), 2);
    }

    #[test]
    fn a_network_problem_names_the_host() {
        let problem = problem(
            tile_server::LayerProblem::Network,
            Some("https://tiles.example.com/{z}/{x}/{y}.png"),
        );
        assert_eq!(
            problem,
            LayerProblem::Network {
                host: "tiles.example.com".to_owned()
            }
        );
        assert_eq!(
            host("wms.example.org:8080?service=WMS"),
            "wms.example.org:8080"
        );
    }

    #[test]
    fn the_same_wall_clock_time_gives_the_same_instant() {
        let then = SystemTime::now() - Duration::from_secs(90);
        assert_eq!(instant(then), instant(then));
        assert!(instant(then) < Instant::now());
    }

    #[test]
    fn a_saved_paris_link_zooms_to_the_city() {
        let mut map = turnout_backend::overlay::LayerInfo {
            id: 1,
            name: "My metro".into(),
            kind: tile_server::LayerKind::Xyz,
            visible: true,
            opacity: 1.0,
            bbox: [-180., -85., 180., 85.],
            problem: None,
            source_url: Some("http://127.0.0.1:17972/metro-paris/{z}/{x}/{y}.png".into()),
        };
        let (center, zoom) = layer(&map).city_view.expect("Paris camera");
        assert!((center[0] - 2.3476).abs() < 0.001 && (center[1] - 48.858).abs() < 0.001);
        assert_eq!(zoom, 18);
        map.source_url = Some("https://tiles.example.org/metro-paris/{z}/{x}/{y}.png".into());
        assert!(layer(&map).city_view.is_none());
    }
}
