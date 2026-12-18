//! One-time migrations, applied when the store opens. Each sets a marker key so
//! it runs once, and later values are the user's own.

use serde_json::{Map, Value, json};

use crate::keys;

/// The default ORM base URL before `orm.sorlie.io`. A saved base with this
/// value is reset once to unset, so it follows the current default.
const PREVIOUS_DEFAULT_ORM_BASE: &str = "https://openrailwaymap.app";
/// The ORM option (the style's `global-state` key) for the overlay theme.
const ORM_THEME_OPTION: &str = "theme";

/// Applies every migration whose marker is missing. `true` when it changed
/// anything, so the store saves.
pub(crate) fn apply(values: &mut Map<String, Value>) -> bool {
    let base = migrate_orm_base(values);
    let theme = migrate_orm_theme(values);
    base || theme
}

fn marker_set(values: &Map<String, Value>, marker: &str) -> bool {
    values.get(marker).and_then(Value::as_bool).unwrap_or(false)
}

/// Before the move of the default to `orm.sorlie.io` the default was
/// [`PREVIOUS_DEFAULT_ORM_BASE`]. A saved base with that value, with or without
/// a trailing slash, becomes unset. Any other value is kept.
fn migrate_orm_base(values: &mut Map<String, Value>) -> bool {
    if marker_set(values, keys::ORM_BASE_DEFAULT_V2) {
        return false;
    }
    let is_previous_default = values
        .get(keys::ORM_BASE_URL)
        .and_then(Value::as_str)
        .is_some_and(|url| url.trim().trim_end_matches('/') == PREVIOUS_DEFAULT_ORM_BASE);
    if is_previous_default {
        values.insert(keys::ORM_BASE_URL.to_owned(), Value::Null);
    }
    values.insert(keys::ORM_BASE_DEFAULT_V2.to_owned(), json!(true));
    true
}

/// Up to v0.6.3 the overlay theme followed the app's map theme and was saved
/// with the other options, so a saved theme from then was never the user's
/// choice. Drops it, so the overlay starts on the style's light default.
fn migrate_orm_theme(values: &mut Map<String, Value>) -> bool {
    if marker_set(values, keys::ORM_THEME_CHOSEN_V1) {
        return false;
    }
    if let Some(Value::Object(options)) = values.get_mut(keys::ORM_OPTIONS) {
        options.remove(ORM_THEME_OPTION);
    }
    values.insert(keys::ORM_THEME_CHOSEN_V1.to_owned(), json!(true));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(values) => values,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn the_previous_default_base_is_reset() {
        for saved in [
            "https://openrailwaymap.app",
            " https://openrailwaymap.app/ ",
        ] {
            let mut values = object(json!({ "orm_base_url": saved }));
            assert!(apply(&mut values));
            assert_eq!(values["orm_base_url"], Value::Null);
            assert_eq!(values["orm_base_default_v2"], json!(true));
        }
    }

    #[test]
    fn other_bases_are_kept() {
        let mut values = object(json!({ "orm_base_url": "http://localhost:8000" }));
        apply(&mut values);
        assert_eq!(values["orm_base_url"], json!("http://localhost:8000"));
        let mut values = Map::new();
        apply(&mut values);
        assert_eq!(values.get("orm_base_url"), None);
    }

    #[test]
    fn the_base_migration_runs_once() {
        // With the marker set, a base chosen after the migration stays.
        let mut values = object(json!({
            "orm_base_url": "https://openrailwaymap.app",
            "orm_base_default_v2": true,
            "orm_theme_chosen_v1": true,
        }));
        assert!(!apply(&mut values));
        assert_eq!(values["orm_base_url"], json!("https://openrailwaymap.app"));
    }

    #[test]
    fn the_theme_migration_drops_only_the_theme() {
        let mut values = object(json!({
            "orm_options": {"theme": "dark", "tracks": "speed", "platforms": false},
        }));
        apply(&mut values);
        assert_eq!(
            values["orm_options"],
            json!({"tracks": "speed", "platforms": false})
        );
        assert_eq!(values["orm_theme_chosen_v1"], json!(true));
    }

    #[test]
    fn the_theme_migration_runs_once() {
        let mut values = object(json!({
            "orm_options": {"theme": "dark"},
            "orm_theme_chosen_v1": true,
            "orm_base_default_v2": true,
        }));
        assert!(!apply(&mut values));
        assert_eq!(values["orm_options"], json!({"theme": "dark"}));
    }
}
