//! ORM option values in a tile URL's query string, so a copied URL keeps the
//! settings it was copied with: `?tracks=voltage_frequency&signals=electricity`.
//!
//! A URL with options renders from the style's defaults plus those options, not
//! from the app's current settings, so it looks the same wherever it is used. A list
//! option is comma-separated, and an empty value is an empty list.

use serde_json::{Map, Number, Value};
use url::form_urlencoded;

/// The option every encoded URL carries, so even the default settings produce a
/// query and read as fixed settings rather than "follow the app".
pub const ALWAYS_ENCODED: &str = "tracks";

/// The query for `state`: [`ALWAYS_ENCODED`] first, then each other option whose
/// value differs from `defaults`, sorted by name. Options `defaults` doesn't
/// declare are left out.
#[must_use]
pub fn encode(state: &Map<String, Value>, defaults: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = state
        .keys()
        .filter(|k| defaults.contains_key(*k))
        .filter(|k| k.as_str() == ALWAYS_ENCODED || state.get(*k) != defaults.get(*k))
        .collect();
    keys.sort_by_key(|k| (k.as_str() != ALWAYS_ENCODED, k.as_str()));
    let mut query = form_urlencoded::Serializer::new(String::new());
    for key in keys {
        if let Some(text) = to_text(&state[key]) {
            query.append_pair(key, &text);
        }
    }
    query.finish()
}

/// `defaults` with the options in `query` applied. A name the style doesn't
/// declare, or a value that doesn't read as its default's type, is skipped.
#[must_use]
pub fn decode(query: &str, defaults: &Map<String, Value>) -> Map<String, Value> {
    let mut state = defaults.clone();
    for (key, text) in form_urlencoded::parse(query.as_bytes()) {
        let Some(value) = defaults
            .get(key.as_ref())
            .and_then(|default| parse_like(default, &text))
        else {
            continue;
        };
        state.insert(key.into_owned(), value);
    }
    state
}

/// Whether `query` names at least one option `defaults` declares. A query that
/// names none (a cache-busting `v=3`) carries no settings.
#[must_use]
pub fn names_option(query: &str, defaults: &Map<String, Value>) -> bool {
    form_urlencoded::parse(query.as_bytes()).any(|(key, _)| defaults.contains_key(key.as_ref()))
}

/// The one query for the options in `query`, whatever their order or spelling of
/// defaults, so equal settings share a cache.
#[must_use]
pub fn canonical(query: &str, defaults: &Map<String, Value>) -> String {
    encode(&decode(query, defaults), defaults)
}

/// The `(zoom, lat, lng)` of an `OpenRailwayMap` link such as
/// `https://openrailwaymap.app/#view=17.33/55.86/-4.25&style=speed`, read from
/// the `view` part of its fragment.
#[must_use]
pub fn parse_orm_link(text: &str) -> Option<(f64, f64, f64)> {
    let url = url::Url::parse(text.trim()).ok()?;
    let fragment = url.fragment()?;
    let view = fragment
        .split('&')
        .find_map(|part| part.strip_prefix("view="))?;
    let parts: Vec<&str> = view.split('/').collect();
    let zoom = parts.first()?.parse::<f64>().ok()?;
    let lat = parts.get(1)?.parse::<f64>().ok()?;
    let lng = parts.get(2)?.parse::<f64>().ok()?;
    Some((zoom, lat, lng))
}

fn to_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ),
        Value::Null | Value::Object(_) => None,
    }
}

/// `text` as a value of `default`'s type.
fn parse_like(default: &Value, text: &str) -> Option<Value> {
    match default {
        Value::String(_) => Some(Value::String(text.to_owned())),
        Value::Bool(_) => text.parse().ok().map(Value::Bool),
        Value::Number(n) if n.is_i64() => text.parse::<i64>().ok().map(Value::from),
        Value::Number(_) => text
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number),
        Value::Array(_) => Some(Value::Array(
            text.split(',')
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_owned()))
                .collect(),
        )),
        Value::Null | Value::Object(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn defaults() -> Map<String, Value> {
        json!({
            "tracks": "usage",
            "signals": [],
            "pois": ["radio", "facility"],
            "showAbandonedInfrastructure": false,
            "date": 2026,
            "bearing": null,
        })
        .as_object()
        .expect("object")
        .clone()
    }

    #[test]
    fn encodes_tracks_and_the_options_that_differ() {
        let mut state = defaults();
        state.insert("signals".into(), json!(["electricity", "speed"]));
        state.insert("showAbandonedInfrastructure".into(), json!(true));
        assert_eq!(
            encode(&state, &defaults()),
            "tracks=usage&showAbandonedInfrastructure=true&signals=electricity%2Cspeed"
        );
        assert_eq!(
            encode(&defaults(), &defaults()),
            "tracks=usage",
            "defaults still read as fixed settings"
        );
    }

    #[test]
    fn decodes_onto_the_defaults_and_skips_what_it_cannot_read() {
        let state = decode(
            "tracks=voltage_frequency&signals=electricity&date=abc&nope=1&pois=",
            &defaults(),
        );
        assert_eq!(state["tracks"], json!("voltage_frequency"));
        assert_eq!(state["signals"], json!(["electricity"]));
        assert_eq!(
            state["pois"],
            json!([]),
            "an empty list option is an empty list"
        );
        assert_eq!(
            state["date"],
            json!(2026),
            "a value of the wrong type keeps the default"
        );
        assert!(!state.contains_key("nope"), "only declared options");
    }

    #[test]
    fn only_declared_names_are_options() {
        assert!(names_option("v=3&tracks=maxspeed", &defaults()));
        assert!(!names_option("v=3", &defaults()));
        assert!(!names_option("", &defaults()));
    }

    #[test]
    fn round_trips_and_canonicalises_order() {
        let a = canonical("signals=electricity&tracks=maxspeed&date=1990", &defaults());
        let b = canonical("date=1990&tracks=maxspeed&signals=electricity", &defaults());
        assert_eq!(a, b);
        assert_eq!(encode(&decode(&a, &defaults()), &defaults()), a);
    }

    #[test]
    fn reads_the_view_of_an_orm_link() {
        assert_eq!(
            parse_orm_link(" https://openrailwaymap.app/#view=17.33/55.86/-4.25&style=speed "),
            Some((17.33, 55.86, -4.25))
        );
        assert_eq!(
            parse_orm_link("https://openrailwaymap.app/#style=speed&view=9/34.2/-117.3"),
            Some((9.0, 34.2, -117.3))
        );
        assert_eq!(parse_orm_link("https://openrailwaymap.app/"), None);
        assert_eq!(parse_orm_link("not a url"), None);
    }
}
