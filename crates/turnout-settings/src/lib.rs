//! Turnout's settings: the one store over `settings.json`, every key in it, the
//! typed [`Settings`] the app edits, and the one-time migrations.
//!
//! The store is the only writer of the file. It keeps keys it doesn't know (a
//! newer or older build's), writes atomically (a temporary file renamed over the
//! old one), and applies the migrations when it opens. [`read_raw`] reads the
//! file before the store exists, for startup code such as crash reporting and
//! the GPU pin.

pub mod keys;
mod migrate;
mod paths;
mod settings;
mod store;
mod timestamp;

pub use paths::{
    APP_IDENTIFIER, SETTINGS_FILE, default_path, read_raw, read_raw_default, stored_gpu_adapter,
};
pub use settings::{
    CloseAction, MapView, NetworkSettings, ORM_CONTROLS, Onboarding, OrmLink, PreferenceChanges,
    Settings, add_orm_link, apply_preferences, forget_orm_link, load, orm_links, orm_options,
    rename_orm_link, set_check_for_updates, set_existing_user_banner_dismissed, set_map_view,
    set_onboarding, set_orm_options, set_tray_notice_shown,
};
pub use store::Store;
pub use timestamp::utc_now_rfc3339;
