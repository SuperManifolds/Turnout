//! The settings store the backend reads and writes: one flat JSON object of
//! keys shared with the app (`settings.json`), opened by `turnout-settings`.

use serde_json::Value;

/// A shared key-value settings store with set-then-save semantics: `set` changes
/// the in-memory copy, `save` writes every key to disk.
pub trait SettingsStore: Send + Sync {
    /// The value under `key`, or `None` when it is absent.
    fn get(&self, key: &str) -> Option<Value>;
    /// Sets `key` in memory; [`save`](Self::save) persists it.
    fn set(&self, key: &str, value: Value);
    /// Sets both related values atomically with respect to snapshots and saves.
    fn set_pair(&self, entries: [(&str, Value); 2]);
    /// Writes the store to disk.
    fn save(&self) -> Result<(), String>;
}

impl SettingsStore for turnout_settings::Store {
    fn get(&self, key: &str) -> Option<Value> {
        turnout_settings::Store::get(self, key)
    }

    fn set(&self, key: &str, value: Value) {
        turnout_settings::Store::set(self, key, value);
    }

    fn set_pair(&self, entries: [(&str, Value); 2]) {
        self.set_many(entries.map(|(key, value)| (key.to_owned(), value)));
    }

    fn save(&self) -> Result<(), String> {
        turnout_settings::Store::save(self).map_err(|e| e.to_string())
    }
}
