//! The panel's model: the words for each state, add-dialog choices and input
//! validation. Plain Rust, no GPUI, so it's tested without a window.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::backend::{
    AppleAvailability, CartoMetroCity, LayerKind, LayerProblem, NewLayer, NimbyActivity,
    ServiceKind, ServiceMap, SourcesSnapshot,
};
use super::copy;

/// Extensions the backend reads as layer files.
pub const FILE_EXTENSIONS: [&str; 6] = ["kmz", "kml", "shp", "geojson", "json", "mbtiles"];
/// Tile placeholders that make a link an XYZ link.
const XYZ_PLACEHOLDERS: [&str; 3] = ["{z}", "{x}", "{y}"];
const QUADKEY_PLACEHOLDER: &str = "{q}";
/// Bing tile links for aerial photos and roads, as stored today.
const BING_AERIAL_URL: &str = "https://ecn.t0.tiles.virtualearth.net/tiles/a{q}?g=1&mkt=en";
const BING_ROAD_URL: &str = "https://ecn.t0.tiles.virtualearth.net/tiles/r{q}?g=1&mkt=en";
const BING_AERIAL_NAME: &str = "Bing Aerial";
const BING_ROAD_NAME: &str = "Bing Roads";
const CARTOMETRO_NAME_PREFIX: &str = "CartoMetro";
/// NIMBY activity this recent counts as "now", and shows a green dot.
const RECENT: Duration = Duration::from_mins(10);

/// The short tag shown next to a layer's name.
#[must_use]
pub fn kind_label(kind: LayerKind) -> &'static str {
    match kind {
        LayerKind::Kmz => "KML/KMZ",
        LayerKind::Shp => "Shapefile",
        LayerKind::GeoJson => "GeoJSON",
        LayerKind::Wms => "WMS",
        LayerKind::ArcGis => "ArcGIS",
        LayerKind::Xyz => "Tile link",
        LayerKind::Wmts => "WMTS",
        LayerKind::Apple => "Apple",
        LayerKind::Bing => "Bing",
        LayerKind::MbTiles => "MBTiles",
    }
}

/// What the user can do about a layer problem, beyond reading about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProblemAction {
    Locate,
    ZoomTo,
    OpenSettings,
}

/// A layer problem in words: what's wrong, what to do next, and the button
/// that does it where there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProblemNote {
    pub text: String,
    pub next_step: &'static str,
    pub action: Option<ProblemAction>,
}

/// The words for `problem` on a layer of `kind`.
#[must_use]
pub fn problem_note(problem: &LayerProblem, kind: LayerKind) -> ProblemNote {
    let note = |text: String, next_step, action| ProblemNote {
        text,
        next_step,
        action,
    };
    match problem {
        LayerProblem::Network { host } => note(
            format!("Can't reach {host}."),
            "Check your internet connection. Turnout tries again when NIMBY Rails next asks for tiles.",
            None,
        ),
        LayerProblem::Forbidden if kind == LayerKind::Apple => note(
            "Apple Maps refused the access key.".into(),
            "Turnout is fetching a fresh Apple Maps key. If this stays, check Settings > Apple Maps.",
            Some(ProblemAction::OpenSettings),
        ),
        LayerProblem::Forbidden => note(
            "The server refused access.".into(),
            "The map may need a key, or the key expired. Check the link with whoever runs the map.",
            None,
        ),
        LayerProblem::Throttled => note(
            "The server is limiting requests.".into(),
            "Tiles will fill in more slowly. There's nothing to change.",
            None,
        ),
        LayerProblem::ServerMessage(message) => note(
            format!("The map server sent an error: {}.", first_line(message)),
            "Check the link, or pick another map from the same server.",
            None,
        ),
        LayerProblem::NoTilesHere => note(
            "The server has no tiles here.".into(),
            "Check the link, or zoom to the area it covers.",
            Some(ProblemAction::ZoomTo),
        ),
        LayerProblem::FileMissing(_) => note(
            "File not found".into(),
            "Choose the file at its new location to keep this map’s settings.",
            Some(ProblemAction::Locate),
        ),
        LayerProblem::FileUnreadable(message) => note(
            format!("Couldn't read this file: {}.", first_line(message)),
            "Choose a working file of the same type.",
            Some(ProblemAction::Locate),
        ),
    }
}

/// Keep enough of a missing path to distinguish similarly named maps.
#[must_use]
pub fn path_hint(path: &Path) -> String {
    match path
        .parent()
        .and_then(Path::file_name)
        .zip(path.file_name())
    {
        Some((dir, file)) => format!("…/{}", Path::new(dir).join(file).display()),
        None => path.display().to_string(),
    }
}

/// The first line of a server or parser message, without a trailing full stop.
fn first_line(message: &str) -> &str {
    message
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.')
}

/// The dot next to a source's NIMBY Rails status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusDot {
    Hollow,
    Half,
    Green,
    Grey,
    Amber,
}

/// A source's NIMBY Rails status as a dot and words. It reports only what
/// was seen, never "disconnected": NIMBY Rails caches tiles, so quiet is normal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NimbyStatus {
    pub dot: StatusDot,
    pub text: String,
}

/// The status line for `activity`, as of `now`.
#[must_use]
pub fn nimby_status(activity: NimbyActivity, now: Instant) -> NimbyStatus {
    let status = |dot, text: &str| NimbyStatus {
        dot,
        text: text.to_owned(),
    };
    match activity {
        NimbyActivity::WaitingForPort(port) => status(
            StatusDot::Amber,
            &format!("Not served. Port {port} is busy. Retrying."),
        ),
        NimbyActivity::NotSeen => status(StatusDot::Hollow, copy::NIMBY_NOT_SEEN),
        NimbyActivity::OpenedLink => status(StatusDot::Half, copy::NIMBY_OPENED),
        NimbyActivity::SomeFailed => status(StatusDot::Amber, copy::NIMBY_FAILED),
        NimbyActivity::LoadedTiles { at } => {
            let ago = now.saturating_duration_since(at);
            let dot = if ago <= RECENT {
                StatusDot::Green
            } else {
                StatusDot::Grey
            };
            NimbyStatus {
                dot,
                text: crate::ui::rail::model::loaded_ago(ago),
            }
        }
    }
}

/// What the stored entries the backend kept are, for the message about them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldKind {
    Layer,
    Source,
}

/// The message for `count` stored entries that couldn't be loaded.
#[must_use]
pub fn held_message(kind: HeldKind, count: usize) -> String {
    match (kind, count) {
        (HeldKind::Layer, 1) => copy::HELD_LAYER_ONE.to_owned(),
        (HeldKind::Source, 1) => copy::HELD_SOURCE_ONE.to_owned(),
        (HeldKind::Layer, n) => format!("{n} maps couldn't be loaded"),
        (HeldKind::Source, n) => format!("{n} map sources couldn't be loaded"),
    }
}

/// How many things on the Map sources page need the user: maps that can't
/// draw, and saved maps or sources Turnout couldn't load. The page's tab shows
/// the count.
#[must_use]
pub fn problem_count(snapshot: &SourcesSnapshot) -> usize {
    let per_source: usize = snapshot
        .sources
        .iter()
        .map(|source| {
            usize::from(matches!(source.nimby, NimbyActivity::WaitingForPort(_)))
                + source.held_layers.len()
                + source
                    .layers
                    .iter()
                    .filter(|layer| layer.problem.is_some())
                    .count()
        })
        .sum();
    per_source + snapshot.held_sources.len()
}

/// "Map source N" with the smallest N no source uses.
#[must_use]
pub fn next_source_name(snapshot: &SourcesSnapshot) -> String {
    (1..=snapshot.sources.len() + 1)
        .map(|n| format!("{} {n}", copy::DEFAULT_SOURCE_NAME))
        .find(|name| snapshot.sources.iter().all(|s| &s.name != name))
        .unwrap_or_default()
}

/// An opacity from 0.0 to 1.0 as a whole percentage.
#[must_use]
pub fn percent(opacity: f32) -> String {
    format!("{}%", (opacity.clamp(0.0, 1.0) * 100.0).round() as u32)
}

/// One kind of map the Add dialog offers, described by what the user has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddChoice {
    File,
    Xyz,
    Wms,
    Wmts,
    ArcGis,
    BingAerial,
    BingRoad,
    AppleMap,
    AppleSatellite,
    CartoMetro,
}

/// The groups of choices in the Add dialog, in display order.
pub const ADD_CHOICES: &[(&str, &[AddChoice])] = &[
    ("From a file", &[AddChoice::File]),
    (
        "From a link",
        &[
            AddChoice::Xyz,
            AddChoice::Wms,
            AddChoice::Wmts,
            AddChoice::ArcGis,
        ],
    ),
    (
        "Ready to use",
        &[
            AddChoice::BingAerial,
            AddChoice::BingRoad,
            AddChoice::AppleMap,
            AddChoice::AppleSatellite,
            AddChoice::CartoMetro,
        ],
    ),
];

impl AddChoice {
    /// The element id of the choice's row.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            AddChoice::File => "choice-file",
            AddChoice::Xyz => "choice-xyz",
            AddChoice::Wms => "choice-wms",
            AddChoice::Wmts => "choice-wmts",
            AddChoice::ArcGis => "choice-arcgis",
            AddChoice::BingAerial => "choice-bing-aerial",
            AddChoice::BingRoad => "choice-bing-road",
            AddChoice::AppleMap => "choice-apple-map",
            AddChoice::AppleSatellite => "choice-apple-satellite",
            AddChoice::CartoMetro => "choice-cartometro",
        }
    }

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            AddChoice::File => copy::CHOICE_FILE,
            AddChoice::Xyz => copy::CHOICE_XYZ,
            AddChoice::Wms => copy::CHOICE_WMS,
            AddChoice::Wmts => copy::CHOICE_WMTS,
            AddChoice::ArcGis => copy::CHOICE_ARCGIS,
            AddChoice::BingAerial => copy::CHOICE_BING_AERIAL,
            AddChoice::BingRoad => copy::CHOICE_BING_ROAD,
            AddChoice::AppleMap => copy::CHOICE_APPLE_MAP,
            AddChoice::AppleSatellite => copy::CHOICE_APPLE_SAT,
            AddChoice::CartoMetro => copy::CHOICE_CARTOMETRO,
        }
    }

    /// The line under the title, which depends on whether Apple has a key.
    #[must_use]
    pub fn help(self, apple: AppleAvailability) -> &'static str {
        match self {
            AddChoice::File => copy::CHOICE_FILE_HELP,
            AddChoice::Xyz => copy::CHOICE_XYZ_HELP,
            AddChoice::Wms => copy::CHOICE_WMS_HELP,
            AddChoice::Wmts => copy::CHOICE_WMTS_HELP,
            AddChoice::ArcGis => copy::CHOICE_ARCGIS_HELP,
            AddChoice::BingAerial | AddChoice::BingRoad => copy::CHOICE_READY,
            AddChoice::AppleMap | AddChoice::AppleSatellite if self.enabled(apple) => {
                copy::CHOICE_APPLE_READY
            }
            AddChoice::AppleMap | AddChoice::AppleSatellite => copy::CHOICE_APPLE_NO_KEY,
            AddChoice::CartoMetro => copy::CHOICE_CARTOMETRO_HELP,
        }
    }

    /// Apple choices need a key; every other choice is always available.
    #[must_use]
    pub fn enabled(self, apple: AppleAvailability) -> bool {
        match self {
            AddChoice::AppleMap => apple.map,
            AddChoice::AppleSatellite => apple.satellite,
            _ => true,
        }
    }

    /// The server kind a link choice lists maps from.
    #[must_use]
    pub fn service(self) -> Option<ServiceKind> {
        match self {
            AddChoice::Wms => Some(ServiceKind::Wms),
            AddChoice::Wmts => Some(ServiceKind::Wmts),
            AddChoice::ArcGis => Some(ServiceKind::ArcGis),
            _ => None,
        }
    }

    /// The layer a choice adds without asking anything more.
    #[must_use]
    pub fn ready_layer(self) -> Option<NewLayer> {
        match self {
            AddChoice::BingAerial => Some(bing_layer(BING_AERIAL_URL, BING_AERIAL_NAME)),
            AddChoice::BingRoad => Some(bing_layer(BING_ROAD_URL, BING_ROAD_NAME)),
            AddChoice::AppleMap => Some(NewLayer::Apple { satellite: false }),
            AddChoice::AppleSatellite => Some(NewLayer::Apple { satellite: true }),
            _ => None,
        }
    }
}

fn bing_layer(url_template: &str, name: &str) -> NewLayer {
    NewLayer::Bing {
        url_template: url_template.to_owned(),
        name: name.to_owned(),
    }
}

/// The layer for a `CartoMetro` city: an `xyz` layer on the local `CartoMetro` proxy.
#[must_use]
pub fn cartometro_layer(city: &CartoMetroCity) -> NewLayer {
    NewLayer::Xyz {
        url_template: city.tile_url.clone(),
        name: format!("{CARTOMETRO_NAME_PREFIX} {}", city.name),
    }
}

/// A WMS may use short scale codes as ids and descriptive titles.
pub fn filter_maps<'a>(
    maps: &'a [ServiceMap],
    query: &str,
) -> impl Iterator<Item = &'a ServiceMap> {
    let query = query.trim().to_lowercase();
    maps.iter().filter(move |map| {
        query.is_empty()
            || map.title.to_lowercase().contains(&query)
            || map.id.to_lowercase().contains(&query)
    })
}

/// Cities whose name contains `query`, ignoring case.
#[must_use]
pub fn filter_cities<'a>(cities: &'a [CartoMetroCity], query: &str) -> Vec<&'a CartoMetroCity> {
    let query = query.trim().to_lowercase();
    cities
        .iter()
        .filter(|c| c.name.to_lowercase().contains(&query))
        .collect()
}

/// A pasted link, trimmed, if it's an http(s) link.
pub fn validate_link(link: &str) -> Result<String, &'static str> {
    let link = link.trim();
    if link.is_empty() {
        return Err(copy::LINK_EMPTY);
    }
    if !(link.starts_with("http://") || link.starts_with("https://")) {
        return Err(copy::LINK_NOT_HTTP);
    }
    Ok(link.to_owned())
}

/// The XYZ layer for a pasted tile link, named after its host as before.
pub fn xyz_layer(link: &str) -> Result<NewLayer, &'static str> {
    let url_template = validate_link(link)?;
    let has_xyz = XYZ_PLACEHOLDERS.iter().all(|p| url_template.contains(p));
    if !has_xyz && !url_template.contains(QUADKEY_PLACEHOLDER) {
        return Err(copy::XYZ_NO_PLACEHOLDERS);
    }
    let name = url_template
        .split('/')
        .find(|s| s.contains('.'))
        .unwrap_or(&url_template)
        .to_owned();
    Ok(NewLayer::Xyz { url_template, name })
}

/// The layer for one map a server listed.
#[must_use]
pub fn service_layer(kind: ServiceKind, url: &str, id: &str, title: &str) -> NewLayer {
    match kind {
        ServiceKind::Wms => NewLayer::Wms {
            url: url.to_owned(),
            layer_name: id.to_owned(),
            name: title.to_owned(),
        },
        ServiceKind::Wmts => NewLayer::Wmts {
            url_template: id.to_owned(),
            name: title.to_owned(),
        },
        ServiceKind::ArcGis => NewLayer::ArcGis {
            url: url.to_owned(),
            service_name: id.to_owned(),
            name: title.to_owned(),
        },
    }
}

/// The file layer for a picked path, after checking it's a file of a kind
/// the backend reads. The message says what's wrong and what to pick.
pub fn file_layer(path: &Path) -> Result<NewLayer, String> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map_or_else(String::new, str::to_ascii_lowercase);
    if extension == "zip" {
        return Err("Unzip the Shapefile and pick the .shp file.".into());
    }
    if !FILE_EXTENSIONS.contains(&extension.as_str()) {
        return Err(format!(
            "{} {}. {}",
            copy::FILE_WRONG_KIND,
            file_name(path),
            copy::FILE_KINDS
        ));
    }
    if !path.is_file() {
        return Err(format!("{} {}.", copy::FILE_NOT_FOUND, path.display()));
    }
    Ok(NewLayer::File {
        path: PathBuf::from(path),
    })
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::sources::backend::{HeldEntry, LayerInfo, SourceInfo};

    fn layer(id: u32, problem: Option<LayerProblem>) -> LayerInfo {
        LayerInfo {
            id,
            name: format!("Map {id}"),
            kind: LayerKind::GeoJson,
            visible: true,
            opacity: 1.0,
            bbox: [10.6, 59.8, 10.9, 60.0],
            city_view: None,
            problem,
        }
    }

    fn source(name: &str) -> SourceInfo {
        SourceInfo {
            id: 1,
            name: name.into(),
            tilejson_url: "http://127.0.0.1:17855/tilejson.json".into(),
            nimby: NimbyActivity::NotSeen,
            layers: Vec::new(),
            held_layers: Vec::new(),
        }
    }

    #[test]
    fn every_problem_has_words_and_a_next_step() {
        let problems = [
            LayerProblem::Network {
                host: "tiles.example.com".into(),
            },
            LayerProblem::Forbidden,
            LayerProblem::Throttled,
            LayerProblem::ServerMessage("LayerNotDefined\nmore".into()),
            LayerProblem::NoTilesHere,
            LayerProblem::FileMissing(PathBuf::from("/maps/survey.kmz")),
            LayerProblem::FileUnreadable("bad zip".into()),
        ];
        for problem in &problems {
            let note = problem_note(problem, LayerKind::Xyz);
            assert!(
                !note.text.is_empty() && !note.next_step.is_empty(),
                "{problem:?}"
            );
        }
        let network = problem_note(&problems[0], LayerKind::Xyz);
        assert_eq!(network.text, "Can't reach tiles.example.com.");
        let server = problem_note(&problems[3], LayerKind::Wms);
        assert_eq!(
            server.text,
            "The map server sent an error: LayerNotDefined."
        );
        let missing = problem_note(&problems[5], LayerKind::Kmz);
        assert_eq!(missing.text, "File not found");
        assert_eq!(missing.action, Some(ProblemAction::Locate));
    }

    #[test]
    fn apple_forbidden_points_to_settings() {
        let note = problem_note(&LayerProblem::Forbidden, LayerKind::Apple);
        assert_eq!(note.action, Some(ProblemAction::OpenSettings));
        assert!(note.next_step.contains("Apple Maps key"));
    }

    #[test]
    fn nimby_status_reports_only_what_was_seen() {
        let now = Instant::now();
        let at = |secs| NimbyActivity::LoadedTiles {
            at: now.checked_sub(Duration::from_secs(secs)).expect("clock"),
        };
        assert_eq!(
            nimby_status(NimbyActivity::NotSeen, now).text,
            "Not seen yet"
        );
        assert_eq!(nimby_status(at(5), now).text, "In NIMBY Rails · just now");
        let recent = nimby_status(at(120), now);
        assert_eq!(
            (recent.dot, recent.text.as_str()),
            (StatusDot::Green, "In NIMBY Rails · 2 min ago")
        );
        let old = nimby_status(at(3 * 3600), now);
        assert_eq!(
            (old.dot, old.text.as_str()),
            (StatusDot::Grey, "In NIMBY Rails · 3 h ago")
        );
    }

    #[test]
    fn next_source_name_skips_names_in_use() {
        let mut snapshot = SourcesSnapshot::default();
        assert_eq!(next_source_name(&snapshot), "Map source 1");
        snapshot.sources = vec![source("Map source 1"), source("Map source 3")];
        assert_eq!(next_source_name(&snapshot), "Map source 2");
    }

    #[test]
    fn xyz_links_need_placeholders() {
        let layer = xyz_layer(" https://tiles.example.com/{z}/{x}/{y}.png ").expect("valid");
        assert_eq!(
            layer,
            NewLayer::Xyz {
                url_template: "https://tiles.example.com/{z}/{x}/{y}.png".into(),
                name: "tiles.example.com".into(),
            }
        );
        assert!(xyz_layer("https://t.example.com/tiles/{q}.jpeg").is_ok());
        assert_eq!(
            xyz_layer("https://maps.example.com/wms"),
            Err(copy::XYZ_NO_PLACEHOLDERS)
        );
        assert_eq!(xyz_layer("tiles/{z}/{x}/{y}"), Err(copy::LINK_NOT_HTTP));
        assert_eq!(xyz_layer("  "), Err(copy::LINK_EMPTY));
    }

    #[test]
    fn cartometro_adds_an_xyz_layer_on_the_local_proxy() {
        let city = CartoMetroCity {
            name: "Paris".into(),
            tile_url: "http://127.0.0.1:17972/paris/{z}/{x}/{y}.png".into(),
        };
        assert_eq!(
            cartometro_layer(&city),
            NewLayer::Xyz {
                url_template: "http://127.0.0.1:17972/paris/{z}/{x}/{y}.png".into(),
                name: "CartoMetro Paris".into(),
            }
        );
    }

    #[test]
    fn picked_files_are_validated() {
        let dir = std::env::temp_dir().join(format!("turnout-sources-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let kmz = dir.join("Survey 1920.KMZ");
        std::fs::write(&kmz, b"PK").expect("write");
        assert_eq!(file_layer(&kmz), Ok(NewLayer::File { path: kmz.clone() }));

        let pdf = dir.join("plan.pdf");
        let wrong = file_layer(&pdf).expect_err("pdf");
        assert!(
            wrong.contains("plan.pdf") && wrong.contains(copy::FILE_KINDS),
            "{wrong}"
        );

        let gone = dir.join("gone.geojson");
        assert!(
            file_layer(&gone)
                .expect_err("missing")
                .starts_with(copy::FILE_NOT_FOUND)
        );
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn apple_choices_need_a_key() {
        let none = AppleAvailability::default();
        assert!(!AddChoice::AppleMap.enabled(none));
        assert_eq!(AddChoice::AppleMap.help(none), copy::CHOICE_APPLE_NO_KEY);
        let both = AppleAvailability {
            map: true,
            satellite: true,
        };
        assert!(AddChoice::AppleSatellite.enabled(both));
        assert!(
            ADD_CHOICES
                .iter()
                .flat_map(|(_, group)| *group)
                .all(|c| !c.title().is_empty())
        );
    }

    #[test]
    fn problem_count_adds_broken_maps_and_held_entries() {
        let held = || HeldEntry {
            summary: "unreadable entry".to_owned(),
        };
        let mut tracing = source("Tracing");
        tracing.layers = vec![
            layer(1, None),
            layer(
                2,
                Some(LayerProblem::FileMissing(PathBuf::from(
                    "/maps/plan.geojson",
                ))),
            ),
            layer(3, Some(LayerProblem::Forbidden)),
        ];
        tracing.held_layers = vec![held()];
        let snapshot = SourcesSnapshot {
            sources: vec![source("Norgeskart"), tracing],
            held_sources: vec![held()],
            ..SourcesSnapshot::default()
        };
        assert_eq!(problem_count(&snapshot), 4);
        assert_eq!(problem_count(&SourcesSnapshot::default()), 0);
    }

    #[test]
    fn held_message_counts() {
        assert_eq!(held_message(HeldKind::Layer, 1), copy::HELD_LAYER_ONE);
        assert!(held_message(HeldKind::Source, 2).starts_with("2 map sources"));
    }

    #[test]
    fn percent_rounds() {
        assert_eq!(percent(0.456), "46%");
        assert_eq!(percent(1.2), "100%");
    }

    #[test]
    fn kml_badge_covers_both_file_formats() {
        assert_eq!(kind_label(LayerKind::Kmz), "KML/KMZ");
    }

    #[test]
    fn zipped_shapefile_has_an_extraction_hint() {
        let message = file_layer(Path::new("Oslo-shp.zip")).expect_err("unzip first");
        assert!(message.contains("Unzip") && message.contains(".shp"));
    }

    #[test]
    fn map_filter_matches_service_ids_and_titles() {
        let maps = [
            ServiceMap {
                id: "N5000".into(),
                title: "Railways".into(),
            },
            ServiceMap {
                id: "N2000".into(),
                title: "Roads".into(),
            },
        ];
        assert_eq!(
            filter_maps(&maps, " n5 ").next().expect("id").title,
            "Railways"
        );
        assert_eq!(
            filter_maps(&maps, "ROAD").next().expect("title").id,
            "N2000"
        );
        assert_eq!(filter_maps(&maps, "boats").count(), 0);
    }
}
