//! The one store over `settings.json`: a flat JSON object kept in memory, with
//! set-then-save semantics, written atomically and with every key preserved.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
    read_only_reason: Option<String>,
    values: Mutex<Map<String, Value>>,
    /// Serializes saves, so an older snapshot never lands after a newer one.
    writing: Mutex<()>,
}

impl Store {
    /// Opens the store at `path` and applies the migrations, saving when one
    /// changes something. A malformed file must be backed up before writing.
    /// Read or backup errors leave the store read-only for this session.
    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let (mut values, read_only_reason) = match read_values(&path) {
            Ok(values) => (values, None),
            Err(error) => {
                let reason = format!("Settings at {} are read-only: {error}", path.display());
                tracing::warn!("{reason}");
                (Map::new(), Some(reason))
            }
        };
        let migrated = migrate::apply(&mut values);
        let store = Self {
            path,
            read_only_reason,
            values: Mutex::new(values),
            writing: Mutex::new(()),
        };
        if migrated
            && store.read_only_reason.is_none()
            && let Err(e) = store.save()
        {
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

    /// Publishes related values together so every snapshot and save sees a complete update.
    pub fn set_many(&self, entries: impl IntoIterator<Item = (String, Value)>) {
        self.values().extend(entries);
    }

    /// Every key and value, as the next save would write them.
    #[must_use]
    pub fn snapshot(&self) -> Map<String, Value> {
        self.values().clone()
    }

    /// Writes every key to the file: a temporary file beside it, flushed to
    /// disk, then renamed over it, so a crash mid-save leaves the old file.
    pub fn save(&self) -> std::io::Result<()> {
        if let Some(reason) = &self.read_only_reason {
            return Err(io::Error::other(reason.clone()));
        }
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = serde_json::to_vec_pretty(&*self.values()).map_err(std::io::Error::other)?;
        write_atomically(&self.path, &bytes)
    }

    fn values(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn read_values(path: &Path) -> io::Result<Map<String, Value>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e),
    };
    if let Ok(Value::Object(values)) = serde_json::from_slice::<Value>(&bytes) {
        return Ok(values);
    }
    let copy = with_suffix(path, UNREADABLE_SUFFIX);
    write_new(&copy, &bytes).map_err(|e| {
        io::Error::other(format!(
            "can't back up malformed settings to {}: {e}",
            copy.display()
        ))
    })?;
    tracing::warn!(
        "malformed settings saved to {}, starting empty",
        copy.display()
    );
    Ok(Map::new())
}

/// `path` with `.suffix` appended to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}

/// Create a private file without following links or replacing an earlier backup.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() {
        remove_partial(path);
    }
    result
}

fn remove_partial(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        tracing::warn!("could not clean up {}: {e}", path.display());
    }
}

fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = with_suffix(path, &format!("{TEMP_SUFFIX}.{}.{id}", std::process::id()));
    write_new(&temp, bytes)?;
    std::fs::rename(&temp, path).inspect_err(|_| remove_partial(&temp))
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
    fn failed_backup_keeps_malformed_settings_read_only() {
        let (_dir, path) = seeded("{\"map_theme\":");
        std::fs::create_dir(with_suffix(&path, UNREADABLE_SUFFIX)).expect("block backup");
        let store = Store::open(&path);
        store.set("map_theme", json!("light"));
        assert!(store.save().is_err());
        assert_eq!(
            std::fs::read_to_string(path).expect("original"),
            "{\"map_theme\":"
        );
    }

    #[test]
    fn malformed_settings_never_overwrite_an_earlier_backup() {
        let (_dir, path) = seeded("{");
        let backup = with_suffix(&path, UNREADABLE_SUFFIX);
        std::fs::write(&backup, "[1]").expect("previous backup");
        let store = Store::open(&path);
        assert_eq!(std::fs::read_to_string(backup).expect("backup"), "[1]");
        assert!(store.save().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn repeated_saves_keep_settings_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = seeded(FIXTURE);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("private");
        let store = Store::open(&path);
        for _ in 0..2 {
            store.save().expect("save");
            let mode = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn saves_do_not_follow_temporary_symlinks() {
        let (dir, path) = seeded(FIXTURE);
        let other = dir.path().join("sources.json");
        std::fs::write(&other, "[]").expect("other file");
        std::os::unix::fs::symlink(&other, with_suffix(&path, TEMP_SUFFIX)).expect("symlink");
        Store::open(&path).save().expect("save");
        assert_eq!(std::fs::read_to_string(other).expect("other"), "[]");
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
