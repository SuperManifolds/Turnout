//! Every user-facing string of the map sources panel.

pub const SECTION_TITLE: &str = "Your map sources";
pub const SECTION_SUBTITLE: &str = "Each one shows up as one map source in NIMBY Rails. The maps inside it are stacked into one picture.";

pub const EMPTY_TITLE: &str = "Add your own maps";
pub const EMPTY_DESCRIPTION: &str = "Trace from old maps, aerial photos or planning documents. Turnout sends them to NIMBY Rails as one map source.";
pub const EMPTY_SOURCE_TITLE: &str = "This source is empty";
pub const EMPTY_SOURCE_DESCRIPTION: &str = "NIMBY Rails shows nothing for it until you add a map.";

pub const ADD_MAP: &str = "Add a map";
pub const NEW_SOURCE: &str = "New map source";
pub const DEFAULT_SOURCE_NAME: &str = "Map source";
pub const COPY_LINK: &str = "Copy link";
pub const COPIED: &str = "Copied";
pub const LINK_PREFIX: &str = "Link for NIMBY Rails:";
pub const SHOW_ALL: &str = "Show on this map and in NIMBY Rails";
pub const HIDE_ALL: &str = "Hide on this map and in NIMBY Rails";
pub const SHOW_LAYER: &str = "Show this map";
pub const HIDE_LAYER: &str = "Hide this map";
pub const RENAME_SOURCE: &str = "Rename map source";
pub const RENAME_LAYER: &str = "Rename map";
pub const RENAME: &str = "Rename";
pub const MOVE_TO: &str = "Move to...";
pub const MOVE_TITLE: &str = "Move map to another source";
pub const LOCATE: &str = "Locate file";
pub const MOVE_UP: &str = "Move up";
pub const MOVE_DOWN: &str = "Move down";
pub const DELETE_SOURCE: &str = "Delete source...";
pub const REMOVE_LAYER: &str = "Remove";
pub const OPACITY: &str = "Opacity";
pub const ZOOM_TO: &str = "Zoom to";
pub const CLOSE_INSPECTOR: &str = "Close";
pub const OPEN_SETTINGS: &str = "Open Settings";
pub const REPORT_PROBLEM: &str = "Report a problem";
pub const DETAILS: &str = "Details";
pub const HIDE_DETAILS: &str = "Hide details";

pub const DELETE_HELD: &str =
    "Deleting this source also permanently deletes the saved maps Turnout couldn't load.";
pub const DELETE_CONFIRM: &str = "Delete source";
pub const DELETE_BODY: &str = "Its maps are removed and its link stops working. Remove the source in NIMBY Rails too (Map options > Sources, select it, Delete). Otherwise a map source you make later may show up there instead.";

pub const HELD_LAYER_ONE: &str =
    "One map couldn't be loaded from your saved setup. Turnout kept it so nothing is lost.";
pub const HELD_SOURCE_ONE: &str =
    "One map source couldn't be loaded from your saved setup. Turnout kept it so nothing is lost.";

pub const NIMBY_NOT_SEEN: &str = "Not seen yet";
pub const NIMBY_OPENED: &str = "NIMBY Rails opened this link";
pub const NIMBY_JUST_NOW: &str = "Loaded tiles just now";
pub const NIMBY_FAILED: &str = "Some tiles failed: see the maps below";

pub const ADD_TITLE_PREFIX: &str = "Add a map to";
pub const ADD_FOOTER: &str = "Maps from the internet need a connection while NIMBY Rails loads them, because Turnout fetches them for the game.";
pub const BACK: &str = "Back";
pub const ADD: &str = "Add";
pub const FIND_MAPS: &str = "Find maps";
pub const LOADING: &str = "Loading...";
pub const PICK_A_MAP: &str = "Pick a map:";
pub const PICK_A_CITY: &str = "Pick a city:";
pub const NO_MAPS_FOUND: &str = "The server answered, but lists no maps Turnout can show.";
pub const FILTER_CITIES: &str = "Filter cities";
pub const PICK_FILE_PROMPT: &str = "Add map";

pub const CHOICE_FILE: &str = "A file on this computer";
pub const CHOICE_FILE_HELP: &str = "KMZ or KML (Google Earth), Shapefile (.shp), GeoJSON, or MBTiles. Good for tracings and old maps.";
pub const CHOICE_XYZ: &str = "A link with {z}/{x}/{y} in it";
pub const CHOICE_XYZ_HELP: &str =
    "A tile link like https://tiles.example.com/{z}/{x}/{y}.png. Links with {q} work too.";
pub const CHOICE_WMS: &str = "A map server link (WMS)";
pub const CHOICE_WMS_HELP: &str = "Often from a national mapping agency or a GIS portal. The link usually contains wms. Turnout lists the maps it offers.";
pub const CHOICE_WMTS: &str = "A tiled map server link (WMTS)";
pub const CHOICE_WMTS_HELP: &str =
    "The link usually contains wmts or ends in WMTSCapabilities.xml.";
pub const CHOICE_ARCGIS: &str = "An ArcGIS server link";
pub const CHOICE_ARCGIS_HELP: &str = "The link contains /arcgis/rest/services.";
pub const CHOICE_BING_AERIAL: &str = "Aerial photos (Bing)";
pub const CHOICE_BING_ROAD: &str = "Road map (Bing)";
pub const CHOICE_READY: &str = "Ready to use, no link needed.";
pub const CHOICE_APPLE_MAP: &str = "Apple Maps";
pub const CHOICE_APPLE_SAT: &str = "Apple satellite photos";
pub const CHOICE_APPLE_READY: &str = "Uses the Apple Maps access key from Settings.";
pub const CHOICE_APPLE_NO_KEY: &str =
    "Needs an Apple Maps access key. Set it up in Settings > Apple Maps.";
pub const CHOICE_CARTOMETRO: &str = "Metro maps from CartoMetro";
pub const CHOICE_CARTOMETRO_HELP: &str =
    "Drawn metro, tram and rail network maps of many cities, from cartometro.com. Pick a city.";

pub const XYZ_PLACEHOLDER: &str = "https://tiles.example.com/{z}/{x}/{y}.png";
pub const WMS_PLACEHOLDER: &str = "https://maps.example.com/wms";
pub const WMTS_PLACEHOLDER: &str = "https://maps.example.com/wmts/WMTSCapabilities.xml";
pub const ARCGIS_PLACEHOLDER: &str = "https://maps.example.com/arcgis/rest/services";

pub const LINK_EMPTY: &str = "Paste a link first.";
pub const LINK_NOT_HTTP: &str = "The link has to start with http:// or https://.";
pub const XYZ_NO_PLACEHOLDERS: &str = "This link has no {z}, {x} and {y} (or {q}) in it, so Turnout can't ask it for tiles. If it's a map server link, go back and pick WMS, WMTS or ArcGIS.";
pub const FILE_KINDS: &str = "Pick a KMZ, KML, Shapefile (.shp), GeoJSON or MBTiles file.";
pub const FILE_WRONG_KIND: &str = "Turnout can't read this kind of file:";
pub const FILE_NOT_FOUND: &str = "Turnout can't open this file:";
pub const PICKER_FAILED: &str = "The file picker didn't open:";
