//! The rail overlay panel's model: presets, the Customize option table, copied
//! link URLs and names, and the NIMBY Rails status of each link. Plain Rust,
//! no GPUI.

use std::time::{Duration, SystemTime};

use serde_json::{Map, Value};
use turnout_core::orm_levels::LEVELS_KEY;
use turnout_core::orm_presets::{CLASSIC_PRESETS, Literal, NONE, classic_state, classic_values};
use turnout_core::orm_url;

use super::seam::{OrmActivity, OrmLink};

/// The ORM server's fixed port. It never moves, so every copied link names it.
pub const ORM_PORT: u16 = 17854;
/// The `TileJSON` URL NIMBY Rails reads, before the options' query.
pub const TILEJSON_URL: &str = "http://127.0.0.1:17854/orm/tilejson.json";
/// The view copied links render: the one unified ORM style.
pub const ORM_VIEW: &str = "orm";
/// Tiles requested this recently count as NIMBY Rails using the link now.
pub const RECENT: Duration = Duration::from_mins(10);
const SECONDS_PER_MINUTE: u64 = 60;
const MINUTES_PER_HOUR: u64 = 60;

/// The option NIMBY Rails' overlay size is kept in, in percent, and its range.
pub const NIMBY_SCALE_KEY: &str = "nimbyScale";
pub const NIMBY_SCALE_MIN: f32 = 100.0;
pub const NIMBY_SCALE_MAX: f32 = 200.0;
pub const NIMBY_SCALE_STEP: f32 = 5.0;
pub const TRACKS_KEY: &str = "tracks";
pub const THEME_KEY: &str = "theme";
pub const SPEED_UNIT_KEY: &str = "speedUnit";
const DARK_THEME: &str = "dark";
const KMH: &str = "kmh";

const LINK_NAME_PREFIX: &str = "ORM";
const CUSTOM_LABEL: &str = "Custom";
const SUMMARY_SEPARATOR: &str = " · ";

/// The preset everything resets to.
pub const RESET_PRESET: &str = "Infrastructure";

/// A preset card: the [`CLASSIC_PRESETS`] entry it applies, its label and the
/// line its hover card shows.
pub struct PresetCard {
    pub preset: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

/// The preset cards, in [`CLASSIC_PRESETS`] order.
pub const PRESET_CARDS: &[PresetCard] = &[
    PresetCard {
        preset: "Infrastructure",
        label: "Infrastructure",
        hint: "Main lines, branches and sidings",
    },
    PresetCard {
        preset: "Speed",
        label: "Speed",
        hint: "Each track by its speed limit",
    },
    PresetCard {
        preset: "Signals",
        label: "Signals",
        hint: "Signals and train protection",
    },
    PresetCard {
        preset: "Electrification",
        label: "Electrification",
        hint: "Voltage, wires and substations",
    },
    PresetCard {
        preset: "Track",
        label: "Track gauge",
        hint: "Each track by its gauge",
    },
    PresetCard {
        preset: "Operator",
        label: "Operator",
        hint: "Who runs each line",
    },
    PresetCard {
        preset: "Route",
        label: "Routes",
        hint: "Train routes on the tracks",
    },
];

/// The legacy per-mode URL views (`/speed/tilejson.json`) and the preset each
/// draws, as the ORM server maps them.
const LEGACY_VIEWS: &[(&str, &str)] = &[
    ("standard", "Infrastructure"),
    ("speed", "Speed"),
    ("signals", "Signals"),
    ("electrification", "Electrification"),
    ("track", "Track gauge"),
    ("operator", "Operator"),
    ("route", "Routes"),
];

/// A choice: the option value and its label.
pub type Choice = (&'static str, &'static str);

/// The track colourings, in openrailwaymap.app's order.
pub const TRACK_CHOICES: &[Choice] = &[
    ("usage", "Usage"),
    ("speed", "Speed"),
    ("train_protection", "Train protection"),
    ("voltage_frequency", "Voltage and frequency"),
    ("maximum_current", "Maximum current"),
    ("power", "Electrical power"),
    ("gauge", "Track gauge"),
    ("loading_gauge", "Loading gauge"),
    ("track_class", "Track class"),
    ("axle_load", "Axle load"),
    ("metre_load", "Metre load"),
    ("operator", "Operator"),
    ("owner", "Owner"),
    ("routes", "Routes"),
    ("passenger_lines", "Number of passenger lines"),
    ("radio", "Radio"),
    ("plain", "Plain"),
];

/// Plain, by operator, by owner or hidden.
const OWNABLE: &[Choice] = &[
    ("plain", "Plain"),
    ("operator", "By operator"),
    ("owner", "By owner"),
    (NONE, "Hidden"),
];

/// How one Customize row sets its option.
pub enum Pick {
    /// One value from a long list, in a select.
    Select(&'static [Choice]),
    /// One value, as radio buttons.
    One(&'static [Choice]),
    /// On (the first value) or off (the second), as a switch.
    Switch(&'static str, &'static str),
    /// Any subset, as checkboxes.
    Many(&'static [Choice]),
}

/// One Customize row: the option it sets, its label and help.
pub struct OptionRow {
    pub key: &'static str,
    pub label: &'static str,
    pub help: Option<&'static str>,
    pub pick: Pick,
}

/// Every option of the ORM style that sets one key, top to bottom.
pub const OPTION_ROWS: &[OptionRow] = &[
    OptionRow {
        key: TRACKS_KEY,
        label: "Colour tracks by",
        help: Some(
            "Usage shows main lines, branches and industrial track. The other choices colour by one property.",
        ),
        pick: Pick::Select(TRACK_CHOICES),
    },
    OptionRow {
        key: "stations",
        label: "Stations",
        help: None,
        pick: Pick::One(&[
            ("station", "By type"),
            ("operator", "By operator"),
            ("owner", "By owner"),
            (NONE, "Hidden"),
        ]),
    },
    OptionRow {
        key: "platforms",
        label: "Platforms",
        help: None,
        pick: Pick::One(&[
            ("plain", "Plain"),
            ("height", "By height"),
            (NONE, "Hidden"),
        ]),
    },
    OptionRow {
        key: "switches",
        label: "Switches (points)",
        help: None,
        pick: Pick::Switch("plain", NONE),
    },
    OptionRow {
        key: "signals",
        label: "Signals",
        help: None,
        pick: Pick::Many(&[
            ("main", "Main"),
            ("distant", "Distant"),
            ("speed", "Speed"),
            ("train_protection", "Train protection"),
            ("electricity", "Electricity"),
            ("station", "Station"),
            ("radio", "Radio"),
            ("shunting", "Shunting"),
            ("other", "Other"),
        ]),
    },
    OptionRow {
        key: "catenaries",
        label: "Overhead wires",
        help: Some("Catenary"),
        pick: Pick::One(OWNABLE),
    },
    OptionRow {
        key: "boxes",
        label: "Signal boxes",
        help: None,
        pick: Pick::One(OWNABLE),
    },
    OptionRow {
        key: "substations",
        label: "Substations",
        help: Some("Power supply"),
        pick: Pick::One(OWNABLE),
    },
    OptionRow {
        key: "pois",
        label: "Points of interest",
        help: None,
        pick: Pick::Many(&[
            ("radio", "Radio"),
            ("facility", "Facility"),
            ("equipment", "Equipment"),
            ("operator", "Operator"),
            ("vacancy_detection", "Vacancy detection"),
            ("electrical_equipment", "Electrical equipment"),
            ("level_crossing", "Level crossing"),
            ("train_protection", "Train protection"),
        ]),
    },
];

/// A choice that sets several options at once.
pub type MultiChoice = (&'static str, &'static [(&'static str, Literal)]);

/// One Customize row whose choices each set several options.
pub struct MultiRow {
    pub id: &'static str,
    pub label: &'static str,
    pub help: Option<&'static str>,
    pub choices: &'static [MultiChoice],
}

/// The "Also show" rows.
pub const ALSO_SHOW_ROWS: &[MultiRow] = &[
    MultiRow {
        id: "future",
        label: "Future lines",
        help: None,
        choices: &[
            (
                "None",
                &[
                    ("showConstructionInfrastructure", Literal::Bool(false)),
                    ("showProposedInfrastructure", Literal::Bool(false)),
                ],
            ),
            (
                "Building only",
                &[
                    ("showConstructionInfrastructure", Literal::Bool(true)),
                    ("showProposedInfrastructure", Literal::Bool(false)),
                ],
            ),
            (
                "Building + plans",
                &[
                    ("showConstructionInfrastructure", Literal::Bool(true)),
                    ("showProposedInfrastructure", Literal::Bool(true)),
                ],
            ),
        ],
    },
    MultiRow {
        id: "old",
        label: "Old lines",
        help: None,
        choices: &[
            (
                "None",
                &[
                    ("showAbandonedInfrastructure", Literal::Bool(false)),
                    ("showRazedInfrastructure", Literal::Bool(false)),
                ],
            ),
            (
                "Abandoned and removed",
                &[
                    ("showAbandonedInfrastructure", Literal::Bool(true)),
                    ("showRazedInfrastructure", Literal::Bool(true)),
                ],
            ),
        ],
    },
    MultiRow {
        id: "station-labels",
        label: "Station labels at low zoom",
        help: None,
        choices: &[
            (
                "Reference code",
                &[("stationLowZoomLabel", Literal::Str("label"))],
            ),
            ("Name", &[("stationLowZoomLabel", Literal::Str("name"))]),
        ],
    },
];

/// The overlay colours row.
pub const COLOURS_ROW: MultiRow = MultiRow {
    id: "colours",
    label: "Overlay colours",
    help: Some("Match your NIMBY Rails map. Light suits the game's default map."),
    choices: &[
        ("Light", &[(THEME_KEY, Literal::Str("light"))]),
        ("Dark", &[(THEME_KEY, Literal::Str(DARK_THEME))]),
    ],
};

/// The speed numbers row, which only NIMBY Rails' tiles use.
pub const SPEED_UNIT_ROW: MultiRow = MultiRow {
    id: "speed-unit",
    label: "Speed numbers",
    help: Some("As mapped keeps the local units. Choose km/h to match NIMBY Rails."),
    choices: &[
        ("As mapped", &[(SPEED_UNIT_KEY, Literal::Str("tagged"))]),
        ("km/h", &[(SPEED_UNIT_KEY, Literal::Str(KMH))]),
    ],
};

/// The Levels option's bands and their labels, lowest first.
pub const LEVEL_BAND_LABELS: [(&str, &str); 3] = [
    ("underground", "Underground"),
    ("ground", "Ground"),
    ("elevated", "Elevated"),
];

/// Whether `options` sets every value a classic preset sets.
#[must_use]
pub fn preset_matches(options: &Map<String, Value>, preset: &str) -> bool {
    CLASSIC_PRESETS
        .iter()
        .find(|(name, _)| *name == preset)
        .is_some_and(|(_, overrides)| {
            classic_values(overrides)
                .iter()
                .all(|(key, value)| options.get(*key) == Some(value))
        })
}

/// The preset `options` show, or `None` when they match none ("Custom").
#[must_use]
pub fn active_preset(options: &Map<String, Value>) -> Option<&'static PresetCard> {
    PRESET_CARDS
        .iter()
        .find(|card| preset_matches(options, card.preset))
}

/// The option values a preset sets.
#[must_use]
pub fn preset_options(preset: &str) -> Map<String, Value> {
    classic_state(preset).unwrap_or_default()
}

/// The values of a multi-option choice.
#[must_use]
pub fn choice_options(values: &[(&'static str, Literal)]) -> Map<String, Value> {
    values
        .iter()
        .map(|(key, literal)| ((*key).to_owned(), literal.to_value()))
        .collect()
}

/// Whether `options` holds every value of a multi-option choice.
#[must_use]
pub fn choice_matches(options: &Map<String, Value>, values: &[(&'static str, Literal)]) -> bool {
    values
        .iter()
        .all(|(key, literal)| options.get(*key) == Some(&literal.to_value()))
}

/// The string value of `key`.
#[must_use]
pub fn string_value<'a>(options: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    options.get(key).and_then(Value::as_str)
}

/// The strings of `key`'s list value.
#[must_use]
pub fn list_values<'a>(options: &'a Map<String, Value>, key: &str) -> Vec<&'a str> {
    options
        .get(key)
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| {
            items.iter().filter_map(Value::as_str).collect()
        })
}

/// `key`'s list with `value` switched on or off.
#[must_use]
pub fn toggled(options: &Map<String, Value>, key: &str, value: &str) -> Value {
    let mut items = list_values(options, key);
    match items.iter().position(|item| *item == value) {
        Some(index) => {
            items.remove(index);
        }
        None => items.push(value),
    }
    Value::from(items)
}

/// The selected levels, as the style's single levels.
#[must_use]
pub fn selected_levels(options: &Map<String, Value>) -> Vec<&'static str> {
    turnout_core::orm_levels::expand_bands(list_values(options, LEVELS_KEY))
}

/// The NIMBY Rails overlay size, in percent, within its range.
#[must_use]
pub fn nimby_scale(options: &Map<String, Value>) -> f32 {
    options
        .get(NIMBY_SCALE_KEY)
        .and_then(Value::as_f64)
        .map_or(NIMBY_SCALE_MIN, |value| {
            (value as f32).clamp(NIMBY_SCALE_MIN, NIMBY_SCALE_MAX)
        })
}

/// The `TileJSON` URL NIMBY Rails reads for a link with `query`. An empty
/// query is a link that follows Turnout's current options.
#[must_use]
pub fn link_url(query: &str) -> String {
    if query.is_empty() {
        TILEJSON_URL.to_owned()
    } else {
        format!("{TILEJSON_URL}?{query}")
    }
}

/// The name for a link copied with `options` and `query`: the name of the
/// copied link with the same query, else "ORM" and the preset, numbered past
/// the names already used.
#[must_use]
pub fn link_name(options: &Map<String, Value>, query: Option<&str>, links: &[OrmLink]) -> String {
    if let Some(same) = query.and_then(|query| links.iter().find(|link| link.query == query)) {
        return same.name.clone();
    }
    let label = active_preset(options).map_or(CUSTOM_LABEL, |card| card.label);
    let base = format!("{LINK_NAME_PREFIX} {label}");
    let taken = |name: &str| links.iter().any(|link| link.name == name);
    if !taken(&base) {
        return base;
    }
    (2..=links.len() + 1)
        .map(|number| format!("{base} {number}"))
        .find(|name| !taken(name))
        .unwrap_or(base)
}

/// A short description of a link's options: the track colouring and the
/// settings that only NIMBY Rails sees, e.g. "Speed · km/h · 140% · dark".
#[must_use]
pub fn summary(query: &str) -> String {
    describe(&query_values(query))
}

/// The active view and its in-game size and colours, for the Customize row.
#[must_use]
pub fn options_summary(options: &Map<String, Value>) -> String {
    let name = active_preset(options).map_or_else(
        || format!("Colour by {}", track_colour(options).to_lowercase()),
        |card| card.label.to_owned(),
    );
    let scale = nimby_scale(options);
    let theme = string_value(options, THEME_KEY).unwrap_or("light");
    format!("{name} · {scale}% · {theme} colours")
}

fn track_colour(read: &Map<String, Value>) -> &str {
    let tracks = string_value(read, TRACKS_KEY).unwrap_or_default();
    TRACK_CHOICES
        .iter()
        .find(|(value, _)| *value == tracks)
        .map_or(tracks, |(_, label)| label)
}

fn describe(read: &Map<String, Value>) -> String {
    let mut parts = vec![track_colour(read).to_owned()];
    if string_value(read, SPEED_UNIT_KEY) == Some(KMH) {
        parts.push("km/h".to_owned());
    }
    let scale = read
        .get(NIMBY_SCALE_KEY)
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if scale > f64::from(NIMBY_SCALE_MIN) {
        parts.push(format!("{scale}%"));
    }
    if string_value(read, THEME_KEY) == Some(DARK_THEME) {
        parts.push(DARK_THEME.to_owned());
    }
    parts.join(SUMMARY_SEPARATOR)
}

/// The summarised options `query` names, each absent one empty or zero.
fn query_values(query: &str) -> Map<String, Value> {
    let blank: Map<String, Value> = [
        (TRACKS_KEY, Value::from("")),
        (SPEED_UNIT_KEY, Value::from("")),
        (THEME_KEY, Value::from("")),
        (NIMBY_SCALE_KEY, Value::from(0)),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect();
    orm_url::decode(query, &blank)
}

/// How NIMBY Rails has used a link, as the dot next to it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    /// Never seen this run.
    NotSeen,
    /// The `TileJSON` was read, no tiles yet.
    Opened,
    /// Tiles requested within [`RECENT`].
    Recent,
    /// Tiles requested earlier.
    Earlier,
    /// The latest tile request failed.
    Failing,
}

/// A link's NIMBY Rails status: the dot and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkStatus {
    pub kind: StatusKind,
    pub text: String,
}

/// The status of a link from what NIMBY Rails fetched through it, as of `now`.
/// Only positive evidence counts: quiet is never "disconnected", because the
/// game reuses tiles it already has.
#[must_use]
pub fn link_status(activity: Option<&OrmActivity>, now: SystemTime) -> LinkStatus {
    let Some(activity) = activity else {
        return status(StatusKind::NotSeen, "Not seen yet".to_owned());
    };
    if activity.last_failed {
        return status(StatusKind::Failing, "Some tiles failed".to_owned());
    }
    match activity.last_tile {
        Some(at) => {
            let age = now.duration_since(at).unwrap_or_default();
            let kind = if age <= RECENT {
                StatusKind::Recent
            } else {
                StatusKind::Earlier
            };
            status(kind, loaded_ago(age))
        }
        None if activity.last_tilejson.is_some() => status(
            StatusKind::Opened,
            "NIMBY Rails opened this link".to_owned(),
        ),
        None => status(StatusKind::NotSeen, "Not seen yet".to_owned()),
    }
}

/// What NIMBY Rails did lately with any source, for the title
/// bar: the most recent tiles, a failure, or an opened link.
#[must_use]
pub fn nimby_summary(rows: &[LinkRow], latest: Option<SystemTime>, now: SystemTime) -> LinkStatus {
    let seen = rows.iter().filter_map(|row| row.activity.as_ref());
    if seen.clone().any(|activity| activity.last_failed) {
        return status(StatusKind::Failing, NIMBY_FAILING.to_owned());
    }
    if let Some(at) = latest {
        let age = now.duration_since(at).unwrap_or_default();
        let kind = if age <= RECENT {
            StatusKind::Recent
        } else {
            StatusKind::Earlier
        };
        return status(kind, loaded_ago(age));
    }
    if seen
        .clone()
        .any(|activity| activity.last_tilejson.is_some())
    {
        return status(StatusKind::Opened, NIMBY_OPENED.to_owned());
    }
    status(StatusKind::NotSeen, NIMBY_NOT_SEEN.to_owned())
}

fn status(kind: StatusKind, text: String) -> LinkStatus {
    LinkStatus { kind, text }
}

/// Shared activity text for the title bar, copied links and map sources.
pub(crate) fn loaded_ago(age: Duration) -> String {
    let minutes = age.as_secs() / SECONDS_PER_MINUTE;
    let age = match minutes {
        0 => "just now".to_owned(),
        m if m < MINUTES_PER_HOUR => format!("{m} min ago"),
        m => format!("{} h ago", m / MINUTES_PER_HOUR),
    };
    format!("In NIMBY Rails · {age}")
}

/// What a row in "Links you've copied" stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// A copied link with frozen options.
    Copied,
    /// A link without options, which follows Turnout's current settings.
    FollowsApp,
    /// A legacy per-mode link such as `/speed/tilejson.json`.
    OldView,
    /// A link NIMBY Rails uses that isn't in the list (copied on another
    /// computer, or before links were listed).
    Unlisted,
}

/// One row of "Links you've copied".
#[derive(Clone, Debug, PartialEq)]
pub struct LinkRow {
    pub name: String,
    pub detail: String,
    pub url: Option<String>,
    pub kind: LinkKind,
    pub activity: Option<OrmActivity>,
}

const NIMBY_FAILING: &str = "Some NIMBY Rails tiles failed";
const NIMBY_OPENED: &str = "NIMBY Rails opened a link, no tiles yet";
const NIMBY_NOT_SEEN: &str = "NIMBY Rails hasn't loaded tiles yet";
const FOLLOWS_APP_DETAIL: &str = "Follows Turnout's current settings";
const OLD_LINK_NAME: &str = "Old link";
const UNLISTED_NAME: &str = "Link in use in NIMBY Rails, not in this list";

/// The rows of "Links you've copied": each copied link with what NIMBY Rails
/// fetched through it, then the links NIMBY Rails uses that aren't listed.
#[must_use]
pub fn link_rows(links: &[OrmLink], activity: &[OrmActivity]) -> Vec<LinkRow> {
    let copied = links.iter().map(|link| copied_row(link, activity));
    let unlisted = activity
        .iter()
        .filter(|seen| !links.iter().any(|link| is_link_activity(link, seen)))
        .map(unlisted_row);
    copied.chain(unlisted).collect()
}

fn is_link_activity(link: &OrmLink, activity: &OrmActivity) -> bool {
    let query = (!link.query.is_empty()).then_some(link.query.as_str());
    activity.view == ORM_VIEW && activity.query.as_deref() == query
}

fn copied_row(link: &OrmLink, activity: &[OrmActivity]) -> LinkRow {
    let (kind, detail) = if link.query.is_empty() {
        (LinkKind::FollowsApp, FOLLOWS_APP_DETAIL.to_owned())
    } else {
        (LinkKind::Copied, summary(&link.query))
    };
    LinkRow {
        name: link.name.clone(),
        detail,
        url: Some(link_url(&link.query)),
        kind,
        activity: activity
            .iter()
            .find(|seen| is_link_activity(link, seen))
            .cloned(),
    }
}

fn unlisted_row(activity: &OrmActivity) -> LinkRow {
    let (name, detail, kind, url) = match (&activity.query, activity.view.as_str()) {
        (None, ORM_VIEW) => (
            OLD_LINK_NAME.to_owned(),
            FOLLOWS_APP_DETAIL.to_owned(),
            LinkKind::FollowsApp,
            Some(link_url("")),
        ),
        (None, view) => (
            OLD_LINK_NAME.to_owned(),
            format!("{} view, follows nothing new", legacy_view_label(view)),
            LinkKind::OldView,
            None,
        ),
        (Some(query), _) => (
            UNLISTED_NAME.to_owned(),
            summary(query),
            LinkKind::Unlisted,
            Some(link_url(query)),
        ),
    };
    LinkRow {
        name,
        detail,
        url,
        kind,
        activity: Some(activity.clone()),
    }
}

fn legacy_view_label(view: &str) -> &str {
    LEGACY_VIEWS
        .iter()
        .find(|(name, _)| *name == view)
        .map_or(view, |(_, label)| label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn options(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn defaults() -> Map<String, Value> {
        super::super::seam::fake::FakeRailBackend::new()
            .defaults()
            .clone()
    }

    fn with_preset(preset: &str) -> Map<String, Value> {
        let mut state = defaults();
        state.extend(preset_options(preset));
        state
    }

    fn link(name: &str, query: &str) -> OrmLink {
        OrmLink {
            name: name.to_owned(),
            query: query.to_owned(),
            copied_at: "2026-12-17T16:00:00Z".to_owned(),
        }
    }

    fn seen(query: Option<&str>, view: &str) -> OrmActivity {
        OrmActivity {
            query: query.map(str::to_owned),
            view: view.to_owned(),
            last_tilejson: None,
            last_tile: None,
            last_failed: false,
        }
    }

    #[test]
    fn preset_cards_follow_the_classic_presets() {
        let cards: Vec<&str> = PRESET_CARDS.iter().map(|card| card.preset).collect();
        let presets: Vec<&str> = CLASSIC_PRESETS.iter().map(|(name, _)| *name).collect();
        assert_eq!(cards, presets);
    }

    #[test]
    fn each_preset_is_recognised_after_it_is_applied() {
        for card in PRESET_CARDS {
            let state = with_preset(card.preset);
            assert_eq!(active_preset(&state).map(|c| c.preset), Some(card.preset));
        }
    }

    #[test]
    fn options_that_match_no_preset_are_custom() {
        let mut state = with_preset("Speed");
        state.insert("switches".into(), json!("plain"));
        assert!(active_preset(&state).is_none());
    }

    #[test]
    fn the_defaults_are_the_infrastructure_preset() {
        assert_eq!(
            active_preset(&defaults()).map(|c| c.preset),
            Some(RESET_PRESET)
        );
    }

    #[test]
    fn a_link_url_carries_its_query() {
        assert_eq!(
            link_url("tracks=speed&signals=speed"),
            "http://127.0.0.1:17854/orm/tilejson.json?tracks=speed&signals=speed"
        );
        assert_eq!(link_url(""), "http://127.0.0.1:17854/orm/tilejson.json");
        assert!(TILEJSON_URL.contains(&ORM_PORT.to_string()));
    }

    #[test]
    fn link_names_follow_the_preset_and_never_repeat() {
        let speed = with_preset("Speed");
        assert_eq!(link_name(&speed, Some("tracks=speed"), &[]), "ORM Speed");
        let taken = [link("ORM Speed", "tracks=speed&theme=dark")];
        assert_eq!(
            link_name(&speed, Some("tracks=speed"), &taken),
            "ORM Speed 2"
        );
        let same = [link("Speed for Leeds", "tracks=speed")];
        assert_eq!(
            link_name(&speed, Some("tracks=speed"), &same),
            "Speed for Leeds"
        );
        let mut custom = speed;
        custom.insert("switches".into(), json!("plain"));
        assert_eq!(link_name(&custom, None, &[]), "ORM Custom");
    }

    #[test]
    fn a_summary_names_the_track_colouring_and_the_game_settings() {
        assert_eq!(
            summary("tracks=speed&nimbyScale=140&speedUnit=kmh&theme=dark"),
            "Speed · km/h · 140% · dark"
        );
        assert_eq!(summary("tracks=usage"), "Usage");
        let options: Map<String, Value> = serde_json::from_str(
            r#"{"tracks": "speed", "nimbyScale": 140, "speedUnit": "kmh", "theme": "light"}"#,
        )
        .expect("valid options");
        assert_eq!(
            options_summary(&options),
            "Colour by speed · 140% · light colours"
        );
        assert_eq!(
            options_summary(&defaults()),
            "Infrastructure · 100% · light colours"
        );
    }

    #[test]
    fn the_title_bar_names_the_latest_tiles_and_any_failure() {
        let now = SystemTime::now();
        let row = |activity: Option<OrmActivity>| LinkRow {
            name: "ORM Speed".to_owned(),
            detail: String::new(),
            url: None,
            kind: LinkKind::Copied,
            activity,
        };
        assert_eq!(nimby_summary(&[], None, now).kind, StatusKind::NotSeen);
        let mut old = seen(Some("tracks=speed"), ORM_VIEW);
        old.last_tile = Some(now - Duration::from_mins(90));
        let mut fresh = seen(Some("tracks=usage"), ORM_VIEW);
        fresh.last_tile = Some(now - Duration::from_mins(2));
        let rows = [row(Some(old)), row(Some(fresh.clone())), row(None)];
        assert_eq!(
            nimby_summary(&rows, fresh.last_tile, now).text,
            "In NIMBY Rails · 2 min ago"
        );
        fresh.last_failed = true;
        assert_eq!(
            nimby_summary(&[row(Some(fresh))], None, now).kind,
            StatusKind::Failing
        );
    }

    #[test]
    fn status_reports_only_what_nimby_rails_did() {
        let now = SystemTime::now();
        assert_eq!(link_status(None, now).text, "Not seen yet");
        let mut activity = seen(Some("tracks=speed"), ORM_VIEW);
        activity.last_tilejson = Some(now);
        assert_eq!(link_status(Some(&activity), now).kind, StatusKind::Opened);
        activity.last_tile = Some(now - Duration::from_secs(3 * 60 + 5));
        let recent = link_status(Some(&activity), now);
        assert_eq!(recent.kind, StatusKind::Recent);
        assert_eq!(recent.text, "In NIMBY Rails · 3 min ago");
        activity.last_tile = Some(now - Duration::from_hours(2));
        let earlier = link_status(Some(&activity), now);
        assert_eq!(earlier.kind, StatusKind::Earlier);
        assert_eq!(earlier.text, "In NIMBY Rails · 2 h ago");
        activity.last_failed = true;
        assert_eq!(link_status(Some(&activity), now).kind, StatusKind::Failing);
    }

    #[test]
    fn rows_pair_links_with_their_activity_and_list_unknown_links() {
        let links = [link("ORM Speed", "tracks=speed"), link("Before", "")];
        let activity = [
            seen(Some("tracks=speed"), ORM_VIEW),
            seen(None, ORM_VIEW),
            seen(None, "signals"),
            seen(Some("tracks=gauge"), ORM_VIEW),
        ];
        let rows = link_rows(&links, &activity);
        let kinds: Vec<&LinkKind> = rows.iter().map(|row| &row.kind).collect();
        assert_eq!(
            kinds,
            [
                &LinkKind::Copied,
                &LinkKind::FollowsApp,
                &LinkKind::OldView,
                &LinkKind::Unlisted
            ]
        );
        assert_eq!(rows[0].activity.as_ref(), Some(&activity[0]));
        assert_eq!(rows[1].detail, "Follows Turnout's current settings");
        assert_eq!(rows[1].activity.as_ref(), Some(&activity[1]));
        assert_eq!(rows[2].detail, "Signals view, follows nothing new");
    }

    #[test]
    fn a_link_without_options_seen_but_not_listed_follows_the_app() {
        let rows = link_rows(&[], &[seen(None, ORM_VIEW)]);
        assert_eq!(rows[0].kind, LinkKind::FollowsApp);
        assert_eq!(rows[0].detail, "Follows Turnout's current settings");
    }

    #[test]
    fn toggling_adds_and_removes_one_value() {
        let state = options(&json!({"signals": ["main"]}));
        assert_eq!(
            toggled(&state, "signals", "speed"),
            json!(["main", "speed"])
        );
        assert_eq!(toggled(&state, "signals", "main"), json!([]));
    }

    #[test]
    fn the_nimby_scale_stays_in_range() {
        assert_eq!(nimby_scale(&options(&json!({"nimbyScale": 140}))), 140.0);
        assert_eq!(
            nimby_scale(&options(&json!({"nimbyScale": 500}))),
            NIMBY_SCALE_MAX
        );
        assert_eq!(nimby_scale(&Map::new()), NIMBY_SCALE_MIN);
    }

    #[test]
    fn every_option_row_is_a_style_option() {
        let defaults = defaults();
        let keys = OPTION_ROWS.iter().map(|row| row.key).chain([
            NIMBY_SCALE_KEY,
            THEME_KEY,
            SPEED_UNIT_KEY,
            LEVELS_KEY,
        ]);
        for key in keys {
            assert!(defaults.contains_key(key), "{key}");
        }
        let multi = ALSO_SHOW_ROWS.iter().chain([&COLOURS_ROW, &SPEED_UNIT_ROW]);
        for row in multi {
            for (_, values) in row.choices {
                for (key, _) in *values {
                    assert!(defaults.contains_key(*key), "{key}");
                }
            }
        }
    }
}
