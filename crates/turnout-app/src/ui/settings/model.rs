//! What the settings pages show and edit, as plain values. The pages never
//! read the store: the backend hands them an [`AppSettings`] and takes one back.

/// The `OpenRailwayMap` server Turnout uses when the setting is empty.
pub const DEFAULT_ORM_BASE: &str = "https://orm.sorlie.io";

const AUTOMATIC_GPU: &str = "Automatic";
const SOFTWARE_GPU_NOTE: &str = "software, slow";
const MISSING_GPU_NOTE: &str = "not found on this computer";

/// The look of Turnout's own map (`map_theme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MapTheme {
    #[default]
    System,
    Light,
    Dark,
}

impl MapTheme {
    /// Every choice, in the order the page lists them.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// The value stored under `map_theme`.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The theme a stored `map_theme` names. Anything unknown follows the system.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|theme| theme.key() == key)
            .unwrap_or_default()
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Match the system",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Apple Maps access: the key Turnout fetches by itself, or the one the user
/// typed in when automatic refresh is off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppleMaps {
    /// `apple_auto_refresh`.
    pub auto_refresh: bool,
    /// `apple_access_key`.
    pub access_key: Option<String>,
    /// `apple_map_version`.
    pub map_version: Option<String>,
    /// `apple_sat_version`.
    pub satellite_version: Option<String>,
}

impl Default for AppleMaps {
    fn default() -> Self {
        Self {
            auto_refresh: true,
            access_key: None,
            map_version: None,
            satellite_version: None,
        }
    }
}

/// Every setting the settings window edits. The store keys each field maps to
/// are named on the field. "Check for updates" (`check_for_updates`) belongs to
/// the updater, which shows its own section on the General page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppSettings {
    /// `on_close`: keep serving maps after closing the main window.
    pub keep_running: bool,
    /// `map_theme`.
    pub map_theme: MapTheme,
    /// `orm_base_url`. `None` uses [`DEFAULT_ORM_BASE`].
    pub orm_base_url: Option<String>,
    /// `gpu_adapter`, an adapter name. `None` picks the best hardware GPU.
    pub gpu_adapter: Option<String>,
    pub apple: AppleMaps,
    /// `crash_reporting`.
    pub crash_reporting: bool,
}

impl AppSettings {
    /// Merge only edits made since `before`. The guide can switch crash
    /// reporting and the token refresher can replace a key while a page is open.
    pub fn merge_edits(&mut self, before: &Self, after: &Self) {
        if before.keep_running != after.keep_running {
            self.keep_running = after.keep_running;
        }
        if before.map_theme != after.map_theme {
            self.map_theme = after.map_theme;
        }
        if before.crash_reporting != after.crash_reporting {
            self.crash_reporting = after.crash_reporting;
        }
        if before.orm_base_url != after.orm_base_url {
            self.orm_base_url.clone_from(&after.orm_base_url);
        }
        if before.gpu_adapter != after.gpu_adapter {
            self.gpu_adapter.clone_from(&after.gpu_adapter);
        }
        if before.apple.auto_refresh != after.apple.auto_refresh {
            self.apple.auto_refresh = after.apple.auto_refresh;
        }
        if before.apple.access_key != after.apple.access_key {
            self.apple.access_key.clone_from(&after.apple.access_key);
        }
        if before.apple.map_version != after.apple.map_version {
            self.apple.map_version.clone_from(&after.apple.map_version);
        }
        if before.apple.satellite_version != after.apple.satellite_version {
            self.apple
                .satellite_version
                .clone_from(&after.apple.satellite_version);
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            keep_running: true,
            map_theme: MapTheme::System,
            orm_base_url: None,
            gpu_adapter: None,
            apple: AppleMaps::default(),
            crash_reporting: true,
        }
    }
}

/// A text field's value as a setting: trimmed, and `None` when empty.
#[must_use]
pub fn optional_text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// One graphics card the rail overlay can draw with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuAdapter {
    /// The name `gpu_adapter` stores and the renderer matches.
    pub name: String,
    /// The graphics API, such as Vulkan or Metal.
    pub backend: String,
    /// `discrete`, `integrated`, `virtual`, `cpu` or `other`.
    pub kind: String,
    /// A software renderer rather than a real graphics card.
    pub is_software: bool,
}

impl GpuAdapter {
    /// The adapter's line in the picker, such as `Apple M2 (Metal, integrated)`.
    #[must_use]
    pub fn label(&self) -> String {
        if self.is_software {
            format!("{} ({}, {SOFTWARE_GPU_NOTE})", self.name, self.backend)
        } else {
            format!("{} ({}, {})", self.name, self.backend, self.kind)
        }
    }
}

/// The automatic choice's line in the picker, naming the card it picks.
#[must_use]
pub fn automatic_gpu_label(adapters: &[GpuAdapter]) -> String {
    adapters
        .iter()
        .find(|adapter| !adapter.is_software)
        .map_or_else(
            || AUTOMATIC_GPU.to_owned(),
            |adapter| format!("{AUTOMATIC_GPU} ({})", adapter.name),
        )
}

/// A saved adapter that isn't installed any more (a driver change, an
/// unplugged eGPU). The picker keeps it as a choice so the setting survives,
/// while the renderer falls back to automatic.
#[must_use]
pub fn missing_gpu(saved: Option<&str>, adapters: &[GpuAdapter]) -> Option<String> {
    let saved = saved.filter(|name| !name.is_empty())?;
    let installed = adapters.iter().any(|adapter| adapter.name == saved);
    (!installed && !adapters.is_empty()).then(|| format!("{saved} ({MISSING_GPU_NOTE})"))
}

/// What the #165 check found out about a custom `OpenRailwayMap` server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ServerCheck {
    /// The field is empty (the default server) or hasn't been checked.
    #[default]
    Idle,
    Checking,
    /// The server answered like an `OpenRailwayMap` server.
    Works,
    /// Why the address doesn't serve `OpenRailwayMap` tiles.
    Problem(String),
}

/// The operating system the Steam launch options are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchOs {
    Windows,
    Linux,
    MacOs,
}

/// Steam launch options that start Turnout with NIMBY Rails
/// (`turnout_backend::nimby_launch::nimby_launch_setup`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSetup {
    pub os: LaunchOs,
    /// The text to paste into NIMBY Rails' Steam launch options. `None` on
    /// macOS, or when Turnout couldn't tell where it is installed.
    pub launch_options: Option<String>,
    /// NIMBY Rails was found in a Steam library on this computer.
    pub nimby_detected: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(name: &str, is_software: bool) -> GpuAdapter {
        GpuAdapter {
            name: name.to_owned(),
            backend: "Vulkan".to_owned(),
            kind: if is_software { "cpu" } else { "discrete" }.to_owned(),
            is_software,
        }
    }

    #[test]
    fn stored_theme_keys_round_trip_and_unknown_follows_the_system() {
        for theme in MapTheme::ALL {
            assert_eq!(MapTheme::from_key(theme.key()), theme);
        }
        assert_eq!(MapTheme::from_key("sepia"), MapTheme::System);
    }

    #[test]
    fn empty_text_is_no_setting() {
        assert_eq!(optional_text("  "), None);
        assert_eq!(
            optional_text(" https://orm.example.net/ ").as_deref(),
            Some("https://orm.example.net/")
        );
    }

    #[test]
    fn automatic_names_the_first_hardware_card() {
        let adapters = [
            adapter("llvmpipe (LLVM 19.1.7, 256 bits)", true),
            adapter("NVIDIA GeForce RTX 5070 Ti", false),
        ];
        assert_eq!(
            automatic_gpu_label(&adapters),
            "Automatic (NVIDIA GeForce RTX 5070 Ti)"
        );
        assert_eq!(automatic_gpu_label(&adapters[..1]), "Automatic");
        assert_eq!(
            adapters[0].label(),
            "llvmpipe (LLVM 19.1.7, 256 bits) (Vulkan, software, slow)"
        );
        assert_eq!(
            adapters[1].label(),
            "NVIDIA GeForce RTX 5070 Ti (Vulkan, discrete)"
        );
    }

    #[test]
    fn a_saved_card_that_is_gone_stays_a_choice() {
        let adapters = [adapter("AMD Radeon RX 7800 XT", false)];
        assert_eq!(
            missing_gpu(Some("NVIDIA GeForce RTX 3060"), &adapters).as_deref(),
            Some("NVIDIA GeForce RTX 3060 (not found on this computer)")
        );
        assert_eq!(missing_gpu(Some("AMD Radeon RX 7800 XT"), &adapters), None);
        assert_eq!(missing_gpu(None, &adapters), None);
        assert_eq!(missing_gpu(Some("NVIDIA GeForce RTX 3060"), &[]), None);
    }
}
