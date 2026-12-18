//! The one store over `settings.json`: a flat JSON object kept in memory, with
//! set-then-save semantics, written atomically and with every key preserved.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

use crate::migrate;

/// Suffix of the temporary file a save writes before renaming it into place.
const TEMP_SUFFIX: &str = "tmp";
/// Suffix of the copy kept of a settings file that couldn't be read.
const UNREADABLE_SUFFIX: &str = "unreadable";

/// The settings store. Every part of the app shares one instance, so a value
/// one writer sets is in the next save of any other. Keys it doesn't know are
/// kept and written back unchanged.
pub struct Store {
    path: PathBuf,
    values: Mutex<Map<String, Value>>,
    /// Serializes saves, so an older snapshot never lands after a newer one.
    writing: Mutex<()>,
}

impl Store {
    /// Opens the store at `path` and applies the migrations, saving when one
    /// changes something. A missing file is an empty store. A file that can't
    /// be read is copied aside (`settings.json.unreadable`) and the store starts
    /// empty, so the next save can't destroy what it held.
    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut values = read_values(&path);
        let migrated = migrate::apply(&mut values);
        let store = Self {
            path,
            values: Mutex::new(values),
            writing: Mutex::new(()),
        };
        if migrated && let Err(e) = store.save() {
            tracing::warn!("could not save the migrated settings: {e}");
        }
        store
    }

    /// The file the store reads and writes.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The value under `key`, or `None` when it is absent.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Value> {
        self.values().get(key).cloned()
    }

    /// Sets `key` in memory; [`save`](Self::save) writes it.
    pub fn set(&self, key: &str, value: Value) {
        self.values().insert(key.to_owned(), value);
    }

    /// Every key and value, as the next save would write them.
    #[must_use]
    pub fn snapshot(&self) -> Map<String, Value> {
        self.values().clone()
    }

    /// Writes every key to the file: a temporary file beside it, flushed to
    /// disk, then renamed over it, so a crash mid-save leaves the old file.
    pub fn save(&self) -> std::io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = serde_json::to_vec_pretty(&*self.values()).map_err(std::io::Error::other)?;
        write_atomically(&self.path, &bytes)
    }

    fn values(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The settings object at `path`. Empty when there is no file, and empty with
/// the file copied aside when it isn't a JSON object.
fn read_values(path: &Path) -> Map<String, Value> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Map::new(),
        Err(e) => {
            tracing::warn!("could not read the settings at {}: {e}", path.display());
            keep_unreadable(path);
            return Map::new();
        }
    };
    if let Ok(Value::Object(values)) = serde_json::from_slice::<Value>(&bytes) {
        return values;
    }
    tracing::warn!(
        "the settings at {} are not a JSON object; starting empty",
        path.display()
    );
    keep_unreadable(path);
    Map::new()
}

/// Copies an unreadable settings file aside before anything overwrites it.
fn keep_unreadable(path: &Path) {
    let copy = with_suffix(path, UNREADABLE_SUFFIX);
    if let Err(e) = std::fs::copy(path, &copy) {
        tracing::warn!("could not keep a copy of the unreadable settings: {e}");
    }
}

/// `path` with `.suffix` appended to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}

fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = with_suffix(path, TEMP_SUFFIX);
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FIXTURE: &str = include_str!("../../turnout-backend/tests/fixtures/settings-v0.8.0.json");

    fn seeded(contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(crate::SETTINGS_FILE);
        std::fs::write(&path, contents).expect("seed the store");
        (dir, path)
    }

    fn on_disk(path: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path).expect("read back")).expect("valid JSON")
    }

    #[test]
    fn a_save_keeps_every_key_it_does_not_know() {
        let (_dir, path) = seeded(FIXTURE);
        let store = Store::open(&path);
        store.set("map_theme", json!("light"));
        store.save().expect("save");

        let mut expected: Value = serde_json::from_str(FIXTURE).expect("fixture");
        expected["map_theme"] = json!("light");
        assert_eq!(on_disk(&path), expected);
        assert_eq!(on_disk(&path)["type_speed_overrides"]["rail"], json!(160));
        assert_eq!(on_disk(&path)["map_labels_language"], json!("nb"));
    }

    #[test]
    fn a_save_leaves_no_temporary_file() {
        let (dir, path) = seeded("{}");
        let store = Store::open(&path);
        store.set("run_count", json!(1));
        store.save().expect("save");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("list")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(crate::SETTINGS_FILE)]);
    }

    #[test]
    fn a_missing_file_is_an_empty_store_saved_on_first_write() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir
            .path()
            .join("io.sorlie.turnout")
            .join(crate::SETTINGS_FILE);
        let store = Store::open(&path);
        assert_eq!(store.get("map_theme"), None);
        store.set("map_theme", json!("dark"));
        store.save().expect("save creates the folder");
        assert_eq!(on_disk(&path)["map_theme"], json!("dark"));
    }

    #[test]
    fn an_unreadable_file_is_kept_aside() {
        let (_dir, path) = seeded("{\"map_theme\": \"dark\",");
        let store = Store::open(&path);
        assert_eq!(store.get("map_theme"), None);
        store.save().expect("save");
        let copy = with_suffix(&path, UNREADABLE_SUFFIX);
        assert_eq!(
            std::fs::read_to_string(copy).expect("the copy"),
            "{\"map_theme\": \"dark\","
        );
    }

    #[test]
    fn values_set_by_one_writer_are_in_another_writers_save() {
        let (_dir, path) = seeded("{}");
        let store = std::sync::Arc::new(Store::open(&path));
        let other = std::sync::Arc::clone(&store);
        std::thread::spawn(move || other.set("apple_access_key", json!("fresh")))
            .join()
            .expect("writer thread");
        store.set("map_theme", json!("dark"));
        store.save().expect("save");
        let saved = on_disk(&path);
        assert_eq!(saved["apple_access_key"], json!("fresh"));
        assert_eq!(saved["map_theme"], json!("dark"));
    }
}
