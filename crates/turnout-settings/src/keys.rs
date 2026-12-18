//! Every top-level key in `settings.json`. Keys a removed feature wrote are
//! listed too: the store keeps them unchanged, so a downgrade still finds them.

// Overlays (written by the backend's overlay persistence).
/// The overlay groups and their layers.
pub const OVERLAY_GROUPS: &str = "overlay_groups";
/// The id the next new overlay group gets. Only ever grows, so a deleted
/// group's id, and its port, is never handed out again.
pub const OVERLAY_NEXT_GROUP_ID: &str = "overlay_next_group_id";

// Rail overlay (`OpenRailwayMap`).
/// The ORM display options: the style's `global-state` key to value.
pub const ORM_OPTIONS: &str = "orm_options";
/// Marker of the one-time drop of the saved overlay theme.
pub const ORM_THEME_CHOSEN_V1: &str = "orm_theme_chosen_v1";
/// The ORM tile server base URL, or null for the default.
pub const ORM_BASE_URL: &str = "orm_base_url";
/// Marker of the one-time reset of the previous default base URL.
pub const ORM_BASE_DEFAULT_V2: &str = "orm_base_default_v2";
/// The Tauri app's rail overlay control layout. Read only.
pub const ORM_CONTROLS: &str = "orm_controls";
/// The ORM links copied for NIMBY Rails, each frozen to its options.
pub const ORM_LINKS: &str = "orm_links";

// Preferences.
pub const ON_CLOSE: &str = "on_close";
pub const MAP_THEME: &str = "map_theme";
pub const GPU_ADAPTER: &str = "gpu_adapter";
pub const CHECK_FOR_UPDATES: &str = "check_for_updates";
pub const APPLE_AUTO_REFRESH: &str = "apple_auto_refresh";
pub const CRASH_REPORTING: &str = "crash_reporting";
pub const APPLE_ACCESS_KEY: &str = "apple_access_key";
pub const APPLE_MAP_VERSION: &str = "apple_map_version";
pub const APPLE_SAT_VERSION: &str = "apple_sat_version";

// App state.
/// The Tauri app's first-launch tour marker. Read only.
pub const TUTORIAL_COMPLETED_V2: &str = "tutorial_completed_v2";
/// The Get started guide's progress, `{ "done": bool, "step": u8 }`.
pub const ONBOARDING_V3: &str = "onboarding_v3";
/// Whether the "still running in the tray" notice was shown.
pub const TRAY_NOTICE_SHOWN: &str = "tray_notice_shown";
/// Whether an existing user dismissed the "what's new" banner.
pub const EXISTING_USER_BANNER_DISMISSED: &str = "existing_user_banner_dismissed";
/// The preview map's camera, `{ "lng": f64, "lat": f64, "zoom": f64 }`.
pub const MAP_VIEW: &str = "map_view";

// Telemetry (written by crash reporting at each launch).
pub const RUN_COUNT: &str = "run_count";
pub const LAST_SEEN_VERSION: &str = "last_seen_version";

// Kept unchanged for a downgrade; no current feature reads them.
/// Blueprint import's NIMBY Rails mods folder.
pub const MODS_DIR_OVERRIDE: &str = "mods_dir_override";
/// Blueprint import's Overpass timeout in seconds.
pub const OVERPASS_TIMEOUT: &str = "overpass_timeout";
/// Blueprint import's per-type speeds.
pub const TYPE_SPEED_OVERRIDES: &str = "type_speed_overrides";
/// The first tour marker, superseded by [`TUTORIAL_COMPLETED_V2`].
pub const TUTORIAL_COMPLETED: &str = "tutorial_completed";
