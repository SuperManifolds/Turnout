//! The settings store the backend reads and writes: one flat JSON object of
//! keys shared with the app (`settings.json`). The app shell supplies it.

use serde_json::Value;

/// A shared key-value settings store with set-then-save semantics: `set` changes
/// the in-memory copy, `save` writes every key to disk.
pub trait SettingsStore: Send + Sync {
    /// The value under `key`, or `None` when it is absent.
    fn get(&self, key: &str) -> Option<Value>;
    /// Sets `key` in memory; [`save`](Self::save) persists it.
    fn set(&self, key: &str, value: Value);
    /// Writes the store to disk.
    fn save(&self) -> Result<(), String>;
}
