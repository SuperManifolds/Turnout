//! Where `settings.json` lives, and the raw reader for code that runs before
//! the store is open.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::keys;

/// The app's bundle identifier, which names its data folder.
pub const APP_IDENTIFIER: &str = "io.sorlie.turnout";
/// The settings file's name inside the data folder.
pub const SETTINGS_FILE: &str = "settings.json";

/// `settings.json` in the app data folder (`dirs::data_dir()/<identifier>`):
/// `~/.local/share` on Linux, Application Support on macOS and the roaming app
/// data folder on Windows. `None` when the OS reports no data folder.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    Some(
        dirs_next::data_dir()?
            .join(APP_IDENTIFIER)
            .join(SETTINGS_FILE),
    )
}

/// The settings file at the default path, read straight off disk. See [`read_raw`].
#[must_use]
pub fn read_raw_default() -> Option<Value> {
    read_raw(&default_path()?)
}

/// The settings file at `path` as raw JSON, for startup code that runs before
/// the store is open (crash reporting, the GPU pin). `None` when there is no
/// file (a fresh install); a warning and `None` when it is unreadable, so
/// callers fall back to defaults.
#[must_use]
pub fn read_raw(path: &Path) -> Option<Value> {
    if !path.exists() {
        return None;
    }
    let parsed = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if parsed.is_none() {
        tracing::warn!(
            "settings at {} are unreadable; using defaults",
            path.display()
        );
    }
    parsed
}

/// The GPU adapter the user pinned, from the settings at the default path.
/// Read before any thread starts, to set `MLN_VULKAN_DEVICE_NAME`.
#[must_use]
pub fn stored_gpu_adapter() -> Option<String> {
    gpu_adapter_in(&read_raw_default()?)
}

fn gpu_adapter_in(raw: &Value) -> Option<String> {
    raw.get(keys::GPU_ADAPTER)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_path(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../turnout-backend/tests/fixtures")
            .join(name)
    }

    #[test]
    fn the_raw_reader_reads_the_data_folder() {
        // On Linux the data folder isn't the config folder, so reading the config
        // folder there would miss the user's choices.
        assert_eq!(
            default_path(),
            dirs_next::data_dir().map(|dir| dir.join(APP_IDENTIFIER).join(SETTINGS_FILE))
        );
    }

    #[test]
    fn the_raw_reader_reads_a_v0_8_0_store() {
        let raw = read_raw(&fixture_path("settings-v0.8.0.json")).expect("the fixture reads");
        assert_eq!(
            gpu_adapter_in(&raw).as_deref(),
            Some("NVIDIA GeForce RTX 4070")
        );
        assert_eq!(
            raw.get(keys::CRASH_REPORTING),
            Some(&serde_json::json!(false))
        );
    }

    #[test]
    fn the_raw_reader_reads_no_store_as_none() {
        assert!(read_raw(&fixture_path("no-such-store.json")).is_none());
        assert_eq!(
            gpu_adapter_in(&serde_json::json!({"gpu_adapter": ""})),
            None,
            "empty means automatic"
        );
    }

    #[test]
    fn the_raw_reader_reads_a_corrupt_store_as_none() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(SETTINGS_FILE);
        std::fs::write(&path, b"{\"map_theme\": ").expect("write");
        assert!(read_raw(&path).is_none());
    }
}
