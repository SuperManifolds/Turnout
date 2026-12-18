//! The seam between the settings pages and the tile servers.
//!
//! The pages ask for everything through [`SettingsBackend`], so they build and
//! are tested without `turnout-backend`. The `Backend` facade implements it:
//! - [`SettingsBackend::settings`] and [`SettingsBackend::save_settings`] map
//!   [`AppSettings`] to the store keys named on its fields, and saving applies
//!   the side effects `set_settings` applies today (ORM base, Apple refresh,
//!   GPU breadcrumb).
//! - [`SettingsBackend::check_orm_base`] is the #165 server check
//!   (`orm_net::probe_base` on `resolve_orm_base(url)`).
//! - [`SettingsBackend::gpu_adapters`] is `gpu::list_gpu_adapters`.
//! - [`SettingsBackend::refresh_apple_key`] is one Apple token refresh.
//! - [`SettingsBackend::launch_setup`] is `nimby_launch::nimby_launch_setup`.
//!
//! Slow calls return a [`BoxFuture`] that the facade drives on its own runtime;
//! the pages await it on GPUI's executor.

use std::future::Future;
use std::pin::Pin;

use super::model::{AppSettings, GpuAdapter, LaunchSetup};

/// A future the backend runs to completion on its own threads.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// What the settings pages need from the tile servers.
pub trait SettingsBackend {
    /// The saved settings.
    fn settings(&self) -> AppSettings;

    /// Queue the edits immediately. Dropping the reply does not cancel a save.
    fn save_settings(
        &self,
        before: &AppSettings,
        settings: &AppSettings,
    ) -> BoxFuture<Result<(), String>>;

    /// Renderer selection at startup, independent of later preferences.
    fn running_gpu(&self) -> Option<String>;

    /// Checks that `url` serves `OpenRailwayMap` tiles. The error says, in a
    /// sentence for the page, why it doesn't.
    fn check_orm_base(&self, url: &str) -> BoxFuture<Result<(), String>>;

    /// The graphics cards on this computer, best first.
    fn gpu_adapters(&self) -> BoxFuture<Vec<GpuAdapter>>;

    /// Fetches a fresh Apple Maps access key and tile versions and saves them.
    fn refresh_apple_key(&self) -> BoxFuture<Result<(), String>>;

    /// The Steam launch options for this install.
    fn launch_setup(&self) -> BoxFuture<LaunchSetup>;
}

/// A backend with fixed answers, for tests and the example window.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::cell::RefCell;

    use super::{BoxFuture, SettingsBackend};
    use crate::ui::settings::model::{
        AppSettings, AppleMaps, GpuAdapter, LaunchOs, LaunchSetup, MapTheme,
    };

    /// The answer [`FakeSettings::check_orm_base`] gives for any address but
    /// [`FakeSettings::WORKING_SERVER`].
    pub const SERVER_PROBLEM: &str = "https://overpass.example.org answered 404 Not Found, so it doesn't look like an OpenRailwayMap server.";

    /// Records every save, and answers with the settings last saved.
    pub struct FakeSettings {
        saved: RefCell<Vec<AppSettings>>,
        current: RefCell<AppSettings>,
        running_gpu: Option<String>,
        adapters: Vec<GpuAdapter>,
        launch: LaunchSetup,
    }

    impl FakeSettings {
        /// The one server address the fake check accepts.
        pub const WORKING_SERVER: &str = "https://orm.example.net";

        #[must_use]
        pub fn new(settings: AppSettings) -> Self {
            Self {
                saved: RefCell::default(),
                running_gpu: settings.gpu_adapter.clone(),
                current: RefCell::new(settings),
                adapters: sample_adapters(),
                launch: LaunchSetup {
                    os: LaunchOs::Windows,
                    launch_options: Some(
                        r#"cmd /c start "" "C:\Program Files\Turnout\turnout-tauri.exe" & start "" %COMMAND%"#
                            .to_owned(),
                    ),
                    nimby_detected: true,
                },
            }
        }

        #[must_use]
        pub fn with_launch(mut self, launch: LaunchSetup) -> Self {
            self.launch = launch;
            self
        }

        /// The settings a newly opened window loads: the last saved ones.
        #[must_use]
        pub fn settings_for_reopen(&self) -> AppSettings {
            self.current.borrow().clone()
        }

        /// Every save, oldest first.
        #[must_use]
        pub fn saves(&self) -> Vec<AppSettings> {
            self.saved.borrow().clone()
        }
    }

    impl SettingsBackend for FakeSettings {
        fn settings(&self) -> AppSettings {
            self.current.borrow().clone()
        }

        fn save_settings(
            &self,
            before: &AppSettings,
            settings: &AppSettings,
        ) -> BoxFuture<Result<(), String>> {
            self.current.borrow_mut().merge_edits(before, settings);
            self.saved.borrow_mut().push(self.settings_for_reopen());
            Box::pin(std::future::ready(Ok(())))
        }

        fn running_gpu(&self) -> Option<String> {
            self.running_gpu.clone()
        }

        fn check_orm_base(&self, url: &str) -> BoxFuture<Result<(), String>> {
            let result = if url.trim_end_matches('/') == Self::WORKING_SERVER {
                Ok(())
            } else {
                Err(SERVER_PROBLEM.to_owned())
            };
            Box::pin(async move { result })
        }

        fn gpu_adapters(&self) -> BoxFuture<Vec<GpuAdapter>> {
            let adapters = self.adapters.clone();
            Box::pin(async move { adapters })
        }

        fn refresh_apple_key(&self) -> BoxFuture<Result<(), String>> {
            let mut settings = self.current.borrow_mut();
            settings.apple.access_key = Some("1767225600_c2FtcGxl".to_owned());
            settings.apple.map_version = Some("10518".to_owned());
            settings.apple.satellite_version = Some("10221".to_owned());
            Box::pin(async { Ok(()) })
        }

        fn launch_setup(&self) -> BoxFuture<LaunchSetup> {
            Box::pin(std::future::ready(self.launch.clone()))
        }
    }

    /// Two hardware cards and a software renderer, as a Linux desktop lists them.
    #[must_use]
    pub fn sample_adapters() -> Vec<GpuAdapter> {
        [
            ("NVIDIA GeForce RTX 5070 Ti", "discrete", false),
            (
                "AMD Radeon Graphics (RADV RAPHAEL_MENDOCINO)",
                "integrated",
                false,
            ),
            ("llvmpipe (LLVM 19.1.7, 256 bits)", "cpu", true),
        ]
        .into_iter()
        .map(|(name, kind, is_software)| GpuAdapter {
            name: name.to_owned(),
            backend: "Vulkan".to_owned(),
            kind: kind.to_owned(),
            is_software,
        })
        .collect()
    }

    /// Settings with every field away from its default, so a round trip that
    /// drops or resets a field shows.
    #[must_use]
    pub fn sample_settings() -> AppSettings {
        AppSettings {
            keep_running: false,
            map_theme: MapTheme::Dark,
            orm_base_url: Some("https://orm.example.net".to_owned()),
            gpu_adapter: Some("AMD Radeon Graphics (RADV RAPHAEL_MENDOCINO)".to_owned()),
            apple: AppleMaps {
                auto_refresh: false,
                access_key: Some("1767225600_dHVybm91dA".to_owned()),
                map_version: Some("10517".to_owned()),
                satellite_version: Some("10220".to_owned()),
            },
            crash_reporting: false,
        }
    }
}
