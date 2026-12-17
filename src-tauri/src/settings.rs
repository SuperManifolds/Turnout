use tauri::{Emitter, Manager};
use tauri_plugin_store::StoreExt;

use crate::error::{CommandError, CommandResult};

pub(crate) const SETTINGS_STORE: &str = "settings.json";

/// Store key marking the first-launch tour as finished. Version-suffixed so
/// adding steps to the tour re-runs it for everyone: bump the suffix and every
/// existing user's stale key is ignored, re-showing the tour once. `_v2` added
/// the "auto-launch with NIMBY Rails" step.
const TUTORIAL_COMPLETED_KEY: &str = "tutorial_completed_v2";
/// Store key marking the one-time reset of a saved [`PREVIOUS_DEFAULT_ORM_BASE`]
/// to the current default. Version-suffixed like [`TUTORIAL_COMPLETED_KEY`]: `_v2`
/// is the move of the default to [`DEFAULT_ORM_BASE`].
const ORM_BASE_MIGRATED_KEY: &str = "orm_base_default_v2";
const ORM_CONTROLS_KEY: &str = "orm_controls";
/// Store key marking the one-time drop of the saved overlay [`ORM_THEME_OPTION`].
/// Up to v0.6.3 the overlay theme followed Turnout's map theme and was saved
/// with the other options, so a saved theme there was never the user's choice.
const ORM_THEME_MIGRATED_KEY: &str = "orm_theme_chosen_v1";
/// The ORM option (the style's `global-state` key) for the overlay theme.
const ORM_THEME_OPTION: &str = "theme";

/// Bundle identifier (from `tauri.conf.json`). Locates the on-disk settings store
/// before the Tauri store plugin is initialised.
const APP_IDENTIFIER: &str = "io.sorlie.turnout";

/// Where the Tauri store plugin keeps the settings store: the app data dir
/// (`dirs::data_dir()/<identifier>`), so `~/.local/share` on Linux, Application
/// Support on macOS and the roaming app data folder on Windows.
fn store_path() -> Option<std::path::PathBuf> {
    Some(
        dirs_next::data_dir()?
            .join(APP_IDENTIFIER)
            .join(SETTINGS_STORE),
    )
}

/// Read the raw settings store JSON straight off disk, for startup code that runs
/// before the Tauri store plugin exists (crash reporting, GPU selection). `None`
/// when the store is absent (fresh install); logs a warning and returns `None`
/// when it is present but unreadable/corrupt, so callers fall back to defaults.
pub(crate) fn read_store_from_disk() -> Option<serde_json::Value> {
    read_store_at(&store_path()?)
}

fn read_store_at(path: &std::path::Path) -> Option<serde_json::Value> {
    if !path.exists() {
        return None;
    }
    let parsed = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if parsed.is_none() {
        tracing::warn!("settings store at {} is unreadable; using defaults", path.display());
    }
    parsed
}

/// The persisted GPU-adapter preference, read directly off disk. Applied to
/// `MLN_VULKAN_DEVICE_NAME` at the very start of `main`, before any threads spawn.
pub(crate) fn stored_gpu_adapter() -> Option<String> {
    gpu_adapter_in(&read_store_from_disk()?)
}

fn gpu_adapter_in(store: &serde_json::Value) -> Option<String> {
    store
        .get("gpu_adapter")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Host serving `OpenRailwayMap` vector tiles, glyphs and sprites. Overridable via
/// [`Settings::orm_base_url`] for users running a self-hosted `OpenRailwayMap` stack.
pub const DEFAULT_ORM_BASE: &str = "https://orm.sorlie.io";

/// Host baked into the tile, sprite and glyph URLs of the bundled `orm.json` by
/// `scripts/build_orm_style.py`. The runtime replaces it with the configured base.
pub const STYLE_SOURCE_BASE: &str = "https://openrailwaymap.app";

/// The default base before [`DEFAULT_ORM_BASE`]. A base saved with this value is
/// reset once to unset (see [`migrate_orm_base`]) so it follows the new default.
const PREVIOUS_DEFAULT_ORM_BASE: &str = "https://openrailwaymap.app";

/// Resolves the configured ORM base URL, falling back to [`DEFAULT_ORM_BASE`] and
/// trimming a trailing slash so callers can append `/path` without doubling it.
pub fn resolve_orm_base(base: Option<&str>) -> String {
    let raw = base.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_ORM_BASE);
    raw.trim_end_matches('/').to_string()
}

const ORM_OPTIONS_KEY: &str = "orm_options";

/// Reads the persisted ORM display options (the new UI's `state` overrides). Empty
/// means every option is at its upstream default. The first read without
/// [`ORM_THEME_MIGRATED_KEY`] applies [`migrate_orm_theme`], persists the result,
/// then sets the marker.
pub fn load_orm_options(app: &tauri::AppHandle) -> serde_json::Map<String, serde_json::Value> {
    let Ok(store) = app.store(SETTINGS_STORE) else {
        return serde_json::Map::new();
    };
    let saved = store
        .get(ORM_OPTIONS_KEY)
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let migrated = store.get(ORM_THEME_MIGRATED_KEY).and_then(|v| v.as_bool()).unwrap_or(false);
    if migrated {
        return saved;
    }
    let options = migrate_orm_theme(saved);
    store.set(ORM_OPTIONS_KEY, serde_json::Value::Object(options.clone()));
    store.set(ORM_THEME_MIGRATED_KEY, serde_json::json!(true));
    if let Err(e) = store.save() {
        tracing::warn!("could not persist the ORM theme migration ({e})");
    }
    options
}

/// The one-time theme migration: drops the saved [`ORM_THEME_OPTION`], so the
/// overlay starts on the style's light default until the user picks a theme.
fn migrate_orm_theme(
    mut options: serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    options.remove(ORM_THEME_OPTION);
    options
}

/// Persists the ORM display options so the user's toggles survive a restart.
pub fn save_orm_options(app: &tauri::AppHandle, options: &serde_json::Map<String, serde_json::Value>) {
    if let Ok(store) = app.store(SETTINGS_STORE) {
        store.set(ORM_OPTIONS_KEY, serde_json::Value::Object(options.clone()));
        if let Err(e) = store.save() {
            tracing::warn!("could not persist ORM options ({e})");
        }
    }
}

/// Features that automatically contact external servers, each an independent
/// opt-in/out flag. Grouped into their own struct to keep [`Settings`] legible.
/// Persisted as flat top-level keys in the store (see [`load`]/[`set_settings`]);
/// crosses the IPC boundary nested under `network`, mirrored on the frontend.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct NetworkSettings {
    /// Check for app updates on launch.
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    /// Fetch a fresh Apple Maps access key and tile versions before they expire.
    #[serde(default = "default_true")]
    pub apple_auto_refresh: bool,
    /// Send automatic crash reports (native crashes, panics, frontend errors) to
    /// Sentry. Opt-out; read from disk at startup by [`crate::crash_reporting`].
    #[serde(default = "default_true")]
    pub crash_reporting: bool,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self { check_for_updates: true, apple_auto_refresh: true, crash_reporting: true }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Settings {
    pub mods_dir_override: Option<String>,
    pub map_theme: String,
    #[serde(default = "default_overpass_timeout")]
    pub overpass_timeout: u32,
    #[serde(default)]
    pub type_speed_overrides: std::collections::HashMap<String, u32>,
    #[serde(default)]
    pub apple_access_key: Option<String>,
    #[serde(default)]
    pub apple_map_version: Option<String>,
    #[serde(default)]
    pub apple_sat_version: Option<String>,
    #[serde(default)]
    pub orm_base_url: Option<String>,
    /// Preferred GPU for ORM rendering, by adapter name (from the settings
    /// picker). `None` = auto-select the best hardware device. Applied via the
    /// `MLN_VULKAN_DEVICE_NAME` env var at startup, so a change needs a restart.
    #[serde(default)]
    pub gpu_adapter: Option<String>,
    /// Whether the user has finished the first-launch tutorial. Gates whether the
    /// guided tour auto-opens on startup; the tour can still be replayed manually.
    #[serde(default)]
    pub tutorial_completed: bool,
    /// Which rail overlay controls the map shows: one of [`ORM_CONTROLS`].
    #[serde(default = "default_orm_controls")]
    pub orm_controls: String,
    #[serde(default)]
    pub network: NetworkSettings,
}

fn default_true() -> bool {
    true
}

/// Rail overlay control layouts: the per-option toolbar, the classic style
/// presets, or both. The first is the default.
const ORM_CONTROLS: &[&str] = &["toolbar", "presets", "both"];

fn default_orm_controls() -> String {
    ORM_CONTROLS[0].to_string()
}

fn default_overpass_timeout() -> u32 {
    60
}

/// Sane bounds for the Overpass query timeout (seconds). A stored 0 would make
/// every query fail instantly; an absurd value would hang the UI on a bad server.
const OVERPASS_TIMEOUT_MIN: u32 = 5;
const OVERPASS_TIMEOUT_MAX: u32 = 600;

impl Default for Settings {
    fn default() -> Self {
        Self {
            mods_dir_override: None,
            map_theme: "system".to_string(),
            overpass_timeout: 60,
            type_speed_overrides: std::collections::HashMap::new(),
            apple_access_key: None,
            apple_map_version: None,
            apple_sat_version: None,
            orm_base_url: None,
            gpu_adapter: None,
            tutorial_completed: false,
            orm_controls: default_orm_controls(),
            network: NetworkSettings::default(),
        }
    }
}

pub fn load(app: &tauri::AppHandle) -> Settings {
    let Ok(store) = app.store(SETTINGS_STORE) else {
        return Settings::default();
    };
    Settings {
        mods_dir_override: store.get("mods_dir_override")
            .and_then(|v| v.as_str().map(String::from)),
        map_theme: store.get("map_theme")
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_else(|| "system".to_string()),
        overpass_timeout: store.get("overpass_timeout")
            .and_then(|v| u32::try_from(v.as_u64()?).ok())
            .unwrap_or(60)
            .clamp(OVERPASS_TIMEOUT_MIN, OVERPASS_TIMEOUT_MAX),
        type_speed_overrides: store.get("type_speed_overrides")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        apple_access_key: store.get("apple_access_key")
            .and_then(|v| v.as_str().map(String::from)),
        apple_map_version: store.get("apple_map_version")
            .and_then(|v| v.as_str().map(String::from)),
        apple_sat_version: store.get("apple_sat_version")
            .and_then(|v| v.as_str().map(String::from)),
        orm_base_url: load_orm_base_url(&store),
        gpu_adapter: store.get("gpu_adapter")
            .and_then(|v| v.as_str().map(String::from)),
        tutorial_completed: store.get(TUTORIAL_COMPLETED_KEY)
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        orm_controls: store.get(ORM_CONTROLS_KEY)
            .and_then(|v| v.as_str().map(String::from))
            .filter(|v| ORM_CONTROLS.contains(&v.as_str()))
            .unwrap_or_else(default_orm_controls),
        network: NetworkSettings {
            check_for_updates: store.get("check_for_updates")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            apple_auto_refresh: store.get("apple_auto_refresh")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            crash_reporting: store.get("crash_reporting")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
        },
    }
}

/// Reads the saved ORM base URL. The first read without [`ORM_BASE_MIGRATED_KEY`]
/// applies [`migrate_orm_base`], persists a changed base, then sets the marker.
fn load_orm_base_url<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>) -> Option<String> {
    let saved = store.get("orm_base_url").and_then(|v| v.as_str().map(String::from));
    let migrated = store.get(ORM_BASE_MIGRATED_KEY).and_then(|v| v.as_bool()).unwrap_or(false);
    let base = migrate_orm_base(saved.clone(), migrated);
    if migrated {
        return base;
    }
    if base != saved {
        store.set("orm_base_url", serde_json::json!(base));
    }
    store.set(ORM_BASE_MIGRATED_KEY, serde_json::json!(true));
    if let Err(e) = store.save() {
        tracing::warn!("could not persist the ORM base URL migration ({e})");
    }
    base
}

/// The one-time default migration: before the marker is set (`migrated` false), a
/// saved [`PREVIOUS_DEFAULT_ORM_BASE`], with or without a trailing slash, becomes
/// unset so it follows [`DEFAULT_ORM_BASE`]. Any other value is kept.
fn migrate_orm_base(saved: Option<String>, migrated: bool) -> Option<String> {
    if migrated {
        return saved;
    }
    saved.filter(|url| url.trim().trim_end_matches('/') != PREVIOUS_DEFAULT_ORM_BASE)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_settings(app: tauri::AppHandle) -> Settings {
    load(&app)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn set_settings(app: tauri::AppHandle, settings: Settings) -> CommandResult<()> {
    let store = app.store(SETTINGS_STORE).map_err(|e| CommandError::Io(e.to_string()))?;
    // Captured before the write below: whether Apple auto-refresh was actually
    // toggled. Waking the refresher on every save (not just a toggle) makes it
    // re-fetch and re-emit `apple-token-refreshed`, which an open settings window
    // relays back into another save — a ~1s infinite loop that reloads the map.
    let auto_refresh_was = store
        .get("apple_auto_refresh")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    // Breadcrumb a GPU-adapter change: it re-points mbgl's render device (applied
    // on the next launch), so it's prime context for a subsequent render crash.
    let gpu_was = store.get("gpu_adapter").and_then(|v| v.as_str().map(String::from));
    if gpu_was.as_deref() != settings.gpu_adapter.as_deref() {
        tracing::info!(
            from = gpu_was.as_deref().unwrap_or("auto"),
            to = settings.gpu_adapter.as_deref().unwrap_or("auto"),
            "GPU adapter changed",
        );
    }
    store.set("mods_dir_override", serde_json::json!(settings.mods_dir_override));
    store.set("check_for_updates", serde_json::json!(settings.network.check_for_updates));
    store.set("map_theme", serde_json::json!(settings.map_theme));
    store.set("overpass_timeout", serde_json::json!(settings.overpass_timeout));
    store.set("type_speed_overrides", serde_json::json!(settings.type_speed_overrides));
    store.set("apple_auto_refresh", serde_json::json!(settings.network.apple_auto_refresh));
    store.set("orm_base_url", serde_json::json!(settings.orm_base_url));
    store.set("gpu_adapter", serde_json::json!(settings.gpu_adapter));
    store.set("crash_reporting", serde_json::json!(settings.network.crash_reporting));
    store.set(ORM_CONTROLS_KEY, serde_json::json!(settings.orm_controls));
    // Completion only ever goes false→true (the tour finishing). OR against the
    // stored value so a save from a settings window that loaded a stale `false`
    // can't un-complete the tutorial.
    let tutorial_done = settings.tutorial_completed
        || store.get(TUTORIAL_COMPLETED_KEY).and_then(|v| v.as_bool()).unwrap_or(false);
    store.set(TUTORIAL_COMPLETED_KEY, serde_json::json!(tutorial_done));
    // While auto-refresh owns the Apple credentials, leave them untouched so a
    // manual save from the settings window (which may hold stale, auto-populated
    // values) can't overwrite the fresher key the refresher just stored.
    if !settings.network.apple_auto_refresh {
        store.set("apple_access_key", serde_json::json!(settings.apple_access_key));
        store.set("apple_map_version", serde_json::json!(settings.apple_map_version));
        store.set("apple_sat_version", serde_json::json!(settings.apple_sat_version));
    }
    store.save().map_err(|e| CommandError::Io(e.to_string()))?;
    // Re-point the live ORM renderer at the (possibly changed) base URL without a
    // restart; it rebuilds its renderers and clears cached tiles.
    if let Some(handle) = app.try_state::<crate::orm_tiles::OrmHandle>() {
        handle.set_base_url(resolve_orm_base(settings.orm_base_url.as_deref()));
    }
    let _ = app.emit("settings-changed", &settings);
    // Re-evaluate auto-refresh now (e.g. it was just re-enabled) instead of
    // waiting out the loop's current sleep — but only on an actual toggle, so an
    // unrelated save can't kick the refresher into the feedback loop above.
    if auto_refresh_was != settings.network.apple_auto_refresh
        && let Some(refresh) = app.try_state::<crate::apple_token::AppleRefresh>()
    {
        refresh.wake();
    }
    Ok(())
}

/// Open an external URL (issue tracker, mailto, etc.) in the OS default handler.
#[tauri::command]
pub fn open_external_url(url: String) -> CommandResult<()> {
    tauri_plugin_opener::open_url(url, None::<&str>)
        .map_err(|e| CommandError::Other(format!("Failed to open URL: {e}")))
}

/// Ask the main window to (re)start the first-launch tutorial. Emitted from the
/// separate settings window's "Replay tutorial" button.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn replay_tutorial(app: tauri::AppHandle) -> CommandResult<()> {
    app.emit("start-tutorial", ()).map_err(|e| CommandError::Other(e.to_string()))?;
    Ok(())
}

#[tauri::command]
pub async fn pick_folder(app: tauri::AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let path = app.dialog().file().blocking_pick_folder()?;
    Some(path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_orm_base_resets_the_previous_default() {
        assert_eq!(migrate_orm_base(Some("https://openrailwaymap.app".into()), false), None);
        assert_eq!(migrate_orm_base(Some(" https://openrailwaymap.app/ ".into()), false), None);
    }

    #[test]
    fn migrate_orm_base_keeps_other_urls() {
        assert_eq!(
            migrate_orm_base(Some("http://localhost:8000".into()), false).as_deref(),
            Some("http://localhost:8000")
        );
        assert_eq!(migrate_orm_base(None, false), None);
    }

    #[test]
    fn migrate_orm_theme_drops_only_the_theme() {
        let saved = serde_json::json!({"theme": "dark", "tracks": "speed", "platforms": false});
        let options = migrate_orm_theme(saved.as_object().cloned().unwrap_or_default());
        assert_eq!(serde_json::Value::Object(options), serde_json::json!({"tracks": "speed", "platforms": false}));
    }

    fn fixture_path(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn the_pre_init_reader_reads_the_file_the_store_plugin_writes() {
        // The plugin keeps the store in the app data dir, which on Linux is not the
        // config dir, so reading the config dir there would miss the user's choices.
        assert_eq!(
            store_path(),
            dirs_next::data_dir().map(|dir| dir.join(APP_IDENTIFIER).join(SETTINGS_STORE))
        );
    }

    #[test]
    fn the_pre_init_reader_reads_a_v0_8_0_store() {
        let store =
            read_store_at(&fixture_path("settings-v0.8.0.json")).expect("the fixture reads");
        assert_eq!(
            gpu_adapter_in(&store).as_deref(),
            Some("NVIDIA GeForce RTX 4070")
        );
        assert_eq!(
            store.get("crash_reporting"),
            Some(&serde_json::json!(false))
        );
    }

    #[test]
    fn the_pre_init_reader_reads_no_store_as_none() {
        assert!(read_store_at(&fixture_path("no-such-store.json")).is_none());
        assert_eq!(
            gpu_adapter_in(&serde_json::json!({"gpu_adapter": ""})),
            None,
            "empty means automatic"
        );
    }

    #[test]
    fn migrate_orm_base_runs_once() {
        // With the marker set, a base chosen after the migration stays.
        assert_eq!(
            migrate_orm_base(Some("https://openrailwaymap.app".into()), true).as_deref(),
            Some("https://openrailwaymap.app")
        );
    }
}
