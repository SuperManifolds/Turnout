//! The "Check for updates" setting, kept in the app's settings store.

use std::io;

/// Store key of the "Check for updates" toggle: a flat boolean in `settings.json`, the key
/// every Turnout version since v0.1.0 reads and writes.
pub const CHECK_FOR_UPDATES_KEY: &str = "check_for_updates";
/// A missing or non-boolean `check_for_updates` means on, as in every earlier version.
const CHECK_FOR_UPDATES_DEFAULT: bool = true;

/// The part of the settings store the updater uses. The backend's store implements it;
/// tests use an in-memory map.
pub trait SettingsStore {
    /// The boolean stored at `key`, or `None` when it is missing or not a boolean.
    fn bool(&self, key: &str) -> Option<bool>;
    /// Stores `value` at `key` and saves the store.
    fn set_bool(&self, key: &str, value: bool) -> io::Result<()>;
}

/// Whether "Check for updates" is on.
pub(super) fn check_for_updates(store: &dyn SettingsStore) -> bool {
    store
        .bool(CHECK_FOR_UPDATES_KEY)
        .unwrap_or(CHECK_FOR_UPDATES_DEFAULT)
}
