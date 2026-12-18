//! The typed settings: what the app reads at once ([`Settings`]), what the
//! settings window writes ([`apply_preferences`]), and the app-state keys each
//! with its own setter, so a stale copy of one never overwrites another.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::keys;
use crate::store::Store;

/// The Tauri app's rail overlay control layouts. The first is the default.
pub const ORM_CONTROLS: &[&str] = &["toolbar", "presets", "both"];
/// The map theme when none is saved.
const DEFAULT_MAP_THEME: &str = "system";

/// Features that contact external servers on their own, each an opt-out.
/// Flat top-level keys on disk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct NetworkSettings {
    /// Check for app updates on launch.
    pub check_for_updates: bool,
    /// Fetch a fresh Apple Maps access key and tile versions before they expire.
    pub apple_auto_refresh: bool,
    /// Send automatic crash reports. Read off disk at startup by crash reporting.
    pub crash_reporting: bool,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            apple_auto_refresh: true,
            crash_reporting: true,
        }
    }
}

/// The Get started guide's progress (`onboarding_v3`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Onboarding {
    pub done: bool,
    pub step: u8,
}

/// The preview map's saved camera (`map_view`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct MapView {
    pub lng: f64,
    pub lat: f64,
    pub zoom: f64,
}

/// An ORM link copied for NIMBY Rails (`orm_links`), frozen to the options it
/// was copied with. `query` is the canonical query from
/// `turnout_core::orm_url::encode`, which also names the link's settings.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OrmLink {
    pub name: String,
    pub query: String,
    /// When it was copied, RFC 3339 in UTC.
    pub copied_at: String,
}

/// What to do when the user closes the main window.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    KeepRunning,
    Quit,
}

/// Every setting the app reads. [`load`] reads it, [`apply_preferences`] writes
/// the preferences in it, and each app-state field has its own setter.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub on_close: CloseAction,
    pub map_theme: String,
    pub apple_access_key: Option<String>,
    pub apple_map_version: Option<String>,
    pub apple_sat_version: Option<String>,
    /// The ORM tile server base URL, `None` for the default.
    pub orm_base_url: Option<String>,
    /// The GPU for ORM rendering, by adapter name; `None` picks the best one.
    /// Applied as `MLN_VULKAN_DEVICE_NAME` at startup, so a change needs a restart.
    pub gpu_adapter: Option<String>,
    /// Whether the Tauri app's tour was finished (`tutorial_completed_v2`).
    /// Read only: kept for a downgrade, never written.
    pub tutorial_completed: bool,
    /// The Tauri app's rail overlay controls, one of [`ORM_CONTROLS`]. Read only.
    pub orm_controls: String,
    pub network: NetworkSettings,
    pub onboarding: Onboarding,
    pub tray_notice_shown: bool,
    pub existing_user_banner_dismissed: bool,
    pub map_view: Option<MapView>,
    pub orm_links: Vec<OrmLink>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            on_close: CloseAction::KeepRunning,
            map_theme: DEFAULT_MAP_THEME.to_owned(),
            apple_access_key: None,
            apple_map_version: None,
            apple_sat_version: None,
            orm_base_url: None,
            gpu_adapter: None,
            tutorial_completed: false,
            orm_controls: ORM_CONTROLS[0].to_owned(),
            network: NetworkSettings::default(),
            onboarding: Onboarding::default(),
            tray_notice_shown: false,
            existing_user_banner_dismissed: false,
            map_view: None,
            orm_links: Vec::new(),
        }
    }
}

/// The value under `key` as a `T`, or `None` when it is absent or another type.
fn read<T: serde::de::DeserializeOwned>(store: &Store, key: &str) -> Option<T> {
    store
        .get(key)
        .and_then(|value| serde_json::from_value(value).ok())
}

/// Reads every setting. An absent key, or one holding the wrong type, reads as
/// its default.
#[must_use]
pub fn load(store: &Store) -> Settings {
    let defaults = Settings::default();
    Settings {
        on_close: read(store, keys::ON_CLOSE).unwrap_or(defaults.on_close),
        map_theme: read(store, keys::MAP_THEME).unwrap_or(defaults.map_theme),
        apple_access_key: read(store, keys::APPLE_ACCESS_KEY),
        apple_map_version: read(store, keys::APPLE_MAP_VERSION),
        apple_sat_version: read(store, keys::APPLE_SAT_VERSION),
        orm_base_url: read(store, keys::ORM_BASE_URL),
        gpu_adapter: read(store, keys::GPU_ADAPTER),
        tutorial_completed: read(store, keys::TUTORIAL_COMPLETED_V2).unwrap_or(false),
        orm_controls: read::<String>(store, keys::ORM_CONTROLS)
            .filter(|controls| ORM_CONTROLS.contains(&controls.as_str()))
            .unwrap_or(defaults.orm_controls),
        network: NetworkSettings {
            check_for_updates: read(store, keys::CHECK_FOR_UPDATES).unwrap_or(true),
            apple_auto_refresh: read(store, keys::APPLE_AUTO_REFRESH).unwrap_or(true),
            crash_reporting: read(store, keys::CRASH_REPORTING).unwrap_or(true),
        },
        onboarding: read(store, keys::ONBOARDING_V3).unwrap_or_default(),
        tray_notice_shown: read(store, keys::TRAY_NOTICE_SHOWN).unwrap_or(false),
        existing_user_banner_dismissed: read(store, keys::EXISTING_USER_BANNER_DISMISSED)
            .unwrap_or(false),
        map_view: read(store, keys::MAP_VIEW),
        orm_links: orm_links(store),
    }
}

/// What [`apply_preferences`] changed that needs action beyond the store.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PreferenceChanges {
    /// `apple_auto_refresh` was switched, so the refresher re-evaluates now.
    pub apple_auto_refresh_toggled: bool,
    /// The GPU adapter before the change, when it changed.
    pub gpu_adapter_was: Option<Option<String>>,
}

/// Writes the preferences in `settings` (the settings window's fields) and
/// saves. The read-only keys and the app-state keys are left alone. While
/// Apple auto-refresh is on, the refresher owns the Apple credentials, so a
/// stale copy here can't overwrite the key it just stored.
pub fn apply_preferences(store: &Store, settings: &Settings) -> std::io::Result<PreferenceChanges> {
    let auto_refresh_was: bool = read(store, keys::APPLE_AUTO_REFRESH).unwrap_or(true);
    let gpu_was: Option<String> = read(store, keys::GPU_ADAPTER);
    let network = &settings.network;
    store.set(keys::CHECK_FOR_UPDATES, json!(network.check_for_updates));
    store.set(keys::ON_CLOSE, json!(settings.on_close));
    store.set(keys::MAP_THEME, json!(settings.map_theme));
    store.set(keys::APPLE_AUTO_REFRESH, json!(network.apple_auto_refresh));
    store.set(keys::ORM_BASE_URL, json!(settings.orm_base_url));
    store.set(keys::GPU_ADAPTER, json!(settings.gpu_adapter));
    store.set(keys::CRASH_REPORTING, json!(network.crash_reporting));
    if !network.apple_auto_refresh {
        store.set(keys::APPLE_ACCESS_KEY, json!(settings.apple_access_key));
        store.set(keys::APPLE_MAP_VERSION, json!(settings.apple_map_version));
        store.set(keys::APPLE_SAT_VERSION, json!(settings.apple_sat_version));
    }
    store.save()?;
    Ok(PreferenceChanges {
        apple_auto_refresh_toggled: auto_refresh_was != network.apple_auto_refresh,
        gpu_adapter_was: (gpu_was != settings.gpu_adapter).then_some(gpu_was),
    })
}

/// Sets one key and saves.
fn set_and_save(store: &Store, key: &str, value: Value) -> std::io::Result<()> {
    store.set(key, value);
    store.save()
}

/// Saves the preview map's camera.
pub fn set_map_view(store: &Store, view: MapView) -> std::io::Result<()> {
    set_and_save(store, keys::MAP_VIEW, json!(view))
}

/// Saves the Get started guide's progress.
pub fn set_onboarding(store: &Store, onboarding: &Onboarding) -> std::io::Result<()> {
    set_and_save(store, keys::ONBOARDING_V3, json!(onboarding))
}

/// Saves the "Check for updates" toggle.
pub fn set_check_for_updates(store: &Store, on: bool) -> std::io::Result<()> {
    set_and_save(store, keys::CHECK_FOR_UPDATES, json!(on))
}

/// Records that the "still running in the tray" notice was shown.
pub fn set_tray_notice_shown(store: &Store) -> std::io::Result<()> {
    set_and_save(store, keys::TRAY_NOTICE_SHOWN, json!(true))
}

/// Records that the existing-user banner was dismissed.
pub fn set_existing_user_banner_dismissed(store: &Store) -> std::io::Result<()> {
    set_and_save(store, keys::EXISTING_USER_BANNER_DISMISSED, json!(true))
}

/// The saved ORM display options. Empty when none are saved, meaning every
/// option is at the style's default.
#[must_use]
pub fn orm_options(store: &Store) -> Map<String, Value> {
    read(store, keys::ORM_OPTIONS).unwrap_or_default()
}

/// Saves the ORM display options.
pub fn set_orm_options(store: &Store, options: &Map<String, Value>) -> std::io::Result<()> {
    set_and_save(store, keys::ORM_OPTIONS, Value::Object(options.clone()))
}

/// The copied ORM links, oldest first. Entries this build can't read are
/// skipped here and kept in the store.
#[must_use]
pub fn orm_links(store: &Store) -> Vec<OrmLink> {
    let Some(Value::Array(entries)) = store.get(keys::ORM_LINKS) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect()
}

/// Applies `change` to the stored `orm_links` entries and saves when it
/// reports a change. Entries this build can't read stay where they are.
fn edit_links(
    store: &Store,
    change: impl FnOnce(&mut Vec<Value>) -> bool,
) -> std::io::Result<bool> {
    let mut entries = match store.get(keys::ORM_LINKS) {
        Some(Value::Array(entries)) => entries,
        _ => Vec::new(),
    };
    if !change(&mut entries) {
        return Ok(false);
    }
    set_and_save(store, keys::ORM_LINKS, Value::Array(entries))?;
    Ok(true)
}

fn has_query(entry: &Value, query: &str) -> bool {
    entry.get("query").and_then(Value::as_str) == Some(query)
}

/// Adds `link`, replacing a link with the same query (the same settings).
pub fn add_orm_link(store: &Store, link: &OrmLink) -> std::io::Result<()> {
    edit_links(store, |entries| {
        entries.retain(|entry| !has_query(entry, &link.query));
        entries.push(json!(link));
        true
    })
    .map(|_| ())
}

/// Renames the link with `query`. `false` when there is none.
pub fn rename_orm_link(store: &Store, query: &str, name: &str) -> std::io::Result<bool> {
    edit_links(store, |entries| {
        let Some(entry) = entries.iter_mut().find(|entry| has_query(entry, query)) else {
            return false;
        };
        entry["name"] = json!(name);
        true
    })
}

/// Forgets the link with `query`. `false` when there is none.
pub fn forget_orm_link(store: &Store, query: &str) -> std::io::Result<bool> {
    edit_links(store, |entries| {
        let before = entries.len();
        entries.retain(|entry| !has_query(entry, query));
        entries.len() != before
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../turnout-backend/tests/fixtures/settings-v0.8.0.json");

    fn store_with(contents: &str) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(crate::SETTINGS_FILE);
        std::fs::write(&path, contents).expect("seed the store");
        let store = Store::open(path);
        (dir, store)
    }

    fn on_disk(store: &Store) -> Value {
        serde_json::from_slice(&std::fs::read(store.path()).expect("read back")).expect("JSON")
    }

    fn link(name: &str, query: &str) -> OrmLink {
        OrmLink {
            name: name.into(),
            query: query.into(),
            copied_at: "2026-12-17T16:00:00Z".into(),
        }
    }

    #[test]
    fn a_v0_8_0_store_loads() {
        let (_dir, store) = store_with(FIXTURE);
        let settings = load(&store);
        assert_eq!(settings.map_theme, "dark");
        assert_eq!(
            settings.gpu_adapter.as_deref(),
            Some("NVIDIA GeForce RTX 4070")
        );
        assert_eq!(settings.orm_controls, "presets");
        assert!(settings.tutorial_completed);
        assert!(!settings.network.crash_reporting);
        assert_eq!(settings.apple_map_version.as_deref(), Some("12707"));
        assert_eq!(settings.onboarding, Onboarding::default());
        assert_eq!(settings.map_view, None);
        assert_eq!(settings.orm_links, []);
        assert_eq!(orm_options(&store)["tracks"], json!("speed"));
    }

    #[test]
    fn keep_running_defaults_on_for_existing_users_and_persists_an_opt_out() {
        let (_dir, store) = store_with(FIXTURE);
        let mut settings = load(&store);
        assert_eq!(settings.on_close, CloseAction::KeepRunning);
        settings.on_close = CloseAction::Quit;
        apply_preferences(&store, &settings).expect("save");
        assert_eq!(load(&Store::open(store.path())).on_close, CloseAction::Quit);
    }

    #[test]
    fn wrong_types_read_as_defaults() {
        let (_dir, store) = store_with(
            r#"{"map_theme": 3, "check_for_updates": "no", "orm_controls": "ribbon", "map_view": [1, 2]}"#,
        );
        let settings = load(&store);
        assert_eq!(settings.map_theme, "system");
        assert!(settings.network.check_for_updates);
        assert_eq!(settings.orm_controls, "toolbar");
        assert_eq!(settings.map_view, None);
    }

    #[test]
    fn preferences_leave_the_read_only_and_state_keys_alone() {
        let (_dir, store) = store_with(FIXTURE);
        let mut settings = load(&store);
        settings.map_theme = "light".into();
        settings.tutorial_completed = false;
        settings.orm_controls = "toolbar".into();
        settings.tray_notice_shown = true;
        apply_preferences(&store, &settings).expect("save");
        let saved = on_disk(&store);
        assert_eq!(saved["map_theme"], json!("light"));
        assert_eq!(saved["tutorial_completed_v2"], json!(true));
        assert_eq!(saved["orm_controls"], json!("presets"));
        assert_eq!(saved.get("tray_notice_shown"), None);
    }

    #[test]
    fn apple_credentials_are_written_only_without_auto_refresh() {
        let (_dir, store) = store_with(FIXTURE);
        let mut settings = load(&store);
        settings.apple_access_key = Some("stale".into());
        apply_preferences(&store, &settings).expect("save");
        assert_eq!(
            on_disk(&store)["apple_access_key"],
            json!("fixture-apple-access-key")
        );

        settings.network.apple_auto_refresh = false;
        let changes = apply_preferences(&store, &settings).expect("save");
        assert!(changes.apple_auto_refresh_toggled);
        assert_eq!(on_disk(&store)["apple_access_key"], json!("stale"));
    }

    #[test]
    fn a_gpu_change_reports_the_old_adapter() {
        let (_dir, store) = store_with(FIXTURE);
        let mut settings = load(&store);
        assert_eq!(
            apply_preferences(&store, &settings).expect("save"),
            PreferenceChanges::default()
        );
        settings.gpu_adapter = None;
        let changes = apply_preferences(&store, &settings).expect("save");
        assert_eq!(
            changes.gpu_adapter_was,
            Some(Some("NVIDIA GeForce RTX 4070".into()))
        );
    }

    #[test]
    fn app_state_keys_round_trip() {
        let (_dir, store) = store_with("{}");
        set_map_view(
            &store,
            MapView {
                lng: 5.32,
                lat: 60.39,
                zoom: 12.5,
            },
        )
        .expect("save");
        set_onboarding(
            &store,
            &Onboarding {
                done: false,
                step: 2,
            },
        )
        .expect("save");
        set_tray_notice_shown(&store).expect("save");
        set_existing_user_banner_dismissed(&store).expect("save");
        let saved = on_disk(&store);
        assert_eq!(
            saved["map_view"],
            json!({"lng": 5.32, "lat": 60.39, "zoom": 12.5})
        );
        assert_eq!(saved["onboarding_v3"], json!({"done": false, "step": 2}));
        let reopened = Store::open(store.path());
        let settings = load(&reopened);
        assert_eq!(
            settings.map_view,
            Some(MapView {
                lng: 5.32,
                lat: 60.39,
                zoom: 12.5
            })
        );
        assert_eq!(settings.onboarding.step, 2);
        assert!(settings.tray_notice_shown && settings.existing_user_banner_dismissed);
    }

    #[test]
    fn orm_links_replace_by_query_and_keep_unreadable_entries() {
        let (_dir, store) = store_with(r#"{"orm_links": [{"name": 7}]}"#);
        add_orm_link(&store, &link("Speed", "tracks=speed")).expect("save");
        add_orm_link(&store, &link("Signals", "tracks=signals")).expect("save");
        add_orm_link(&store, &link("Speed again", "tracks=speed")).expect("save");
        let names: Vec<String> = orm_links(&store).into_iter().map(|l| l.name).collect();
        assert_eq!(names, ["Signals", "Speed again"]);
        assert!(rename_orm_link(&store, "tracks=signals", "Signals 2030").expect("save"));
        assert!(!rename_orm_link(&store, "tracks=none", "Nothing").expect("no save"));
        assert!(forget_orm_link(&store, "tracks=speed").expect("save"));
        let saved = on_disk(&store);
        assert_eq!(saved["orm_links"][0], json!({"name": 7}));
        assert_eq!(saved["orm_links"][1]["name"], json!("Signals 2030"));
        assert_eq!(saved["orm_links"].as_array().map(Vec::len), Some(2));
    }
}
