//! The settings pages' seam on the facade. The pages edit an [`AppSettings`];
//! saving writes it over the stored settings, so keys the pages don't show
//! (such as `check_for_updates`, which the updater owns) keep their value.

use turnout_app::ui::settings::model::{
    AppSettings, AppleMaps, GpuAdapter, LaunchOs, LaunchSetup, MapTheme,
};
use turnout_app::ui::settings::{BoxFuture, SettingsBackend};
use turnout_backend::gpu::GpuInfo;
use turnout_backend::nimby_launch::NimbyLaunchSetup;
use turnout_settings::{CloseAction, Settings};

use super::Facade;

/// The `os` value `nimby_launch_setup` reports on each system.
const OS_WINDOWS: &str = "windows";
const OS_LINUX: &str = "linux";

impl SettingsBackend for Facade {
    fn settings(&self) -> AppSettings {
        app_settings(&turnout_backend::Backend::settings(self))
    }

    fn save_settings(&self, settings: &AppSettings) -> Result<(), String> {
        let mut stored = turnout_backend::Backend::settings(self);
        apply(settings, &mut stored);
        self.set_settings(&stored).map_err(|e| e.to_string())?;
        if !settings.apple.auto_refresh
            && let Some(key) = settings.apple.access_key.as_deref()
        {
            self.update_apple_urls(
                key,
                settings.apple.map_version.as_deref(),
                settings.apple.satellite_version.as_deref(),
            );
        }
        Ok(())
    }

    fn check_orm_base(&self, url: &str) -> BoxFuture<Result<(), String>> {
        Box::pin(turnout_backend::Backend::check_orm_base(self, url))
    }

    fn gpu_adapters(&self) -> BoxFuture<Vec<GpuAdapter>> {
        let facade = self.clone();
        let listing = self
            .handle()
            .spawn_blocking(move || facade.list_gpu_adapters());
        Box::pin(async move {
            listing.await.map_or_else(
                |_| Vec::new(),
                |gpus| gpus.into_iter().map(adapter).collect(),
            )
        })
    }

    fn refresh_apple_key(&self) -> BoxFuture<Result<(), String>> {
        let refresh = self.refresh_apple_token();
        Box::pin(async move { refresh.await.map_err(|e| e.to_string()) })
    }

    fn launch_setup(&self) -> LaunchSetup {
        launch(turnout_backend::Backend::launch_setup(self))
    }
}

/// The stored settings as the pages show them.
fn app_settings(settings: &Settings) -> AppSettings {
    AppSettings {
        keep_running: settings.on_close == CloseAction::KeepRunning,
        map_theme: MapTheme::from_key(&settings.map_theme),
        orm_base_url: settings.orm_base_url.clone(),
        gpu_adapter: settings.gpu_adapter.clone(),
        apple: AppleMaps {
            auto_refresh: settings.network.apple_auto_refresh,
            access_key: settings.apple_access_key.clone(),
            map_version: settings.apple_map_version.clone(),
            satellite_version: settings.apple_sat_version.clone(),
        },
        crash_reporting: settings.network.crash_reporting,
    }
}

/// Writes the pages' fields into `stored`, leaving every other field alone.
fn apply(settings: &AppSettings, stored: &mut Settings) {
    stored.on_close = if settings.keep_running {
        CloseAction::KeepRunning
    } else {
        CloseAction::Quit
    };
    settings.map_theme.key().clone_into(&mut stored.map_theme);
    stored.orm_base_url.clone_from(&settings.orm_base_url);
    stored.gpu_adapter.clone_from(&settings.gpu_adapter);
    stored.network.apple_auto_refresh = settings.apple.auto_refresh;
    stored
        .apple_access_key
        .clone_from(&settings.apple.access_key);
    stored
        .apple_map_version
        .clone_from(&settings.apple.map_version);
    stored
        .apple_sat_version
        .clone_from(&settings.apple.satellite_version);
    stored.network.crash_reporting = settings.crash_reporting;
}

fn adapter(gpu: GpuInfo) -> GpuAdapter {
    GpuAdapter {
        name: gpu.name,
        backend: gpu.backend,
        kind: gpu.kind,
        is_software: gpu.is_software,
    }
}

fn launch(setup: NimbyLaunchSetup) -> LaunchSetup {
    let os = match setup.os {
        OS_WINDOWS => LaunchOs::Windows,
        OS_LINUX => LaunchOs::Linux,
        _ => LaunchOs::MacOs,
    };
    LaunchSetup {
        os,
        launch_options: setup.launch_options,
        nimby_detected: setup.nimby_detected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_the_pages_keeps_the_keys_they_dont_show() {
        let mut stored = Settings::default();
        stored.network.check_for_updates = false;
        stored.orm_controls = "toolbar".to_owned();
        let mut page = app_settings(&stored);
        page.keep_running = false;
        page.apple.auto_refresh = true;
        page.apple.map_version = Some("10518".into());
        page.map_theme = MapTheme::Dark;
        page.orm_base_url = Some("https://orm.example.net".to_owned());
        page.crash_reporting = false;
        apply(&page, &mut stored);
        assert_eq!(stored.on_close, CloseAction::Quit);
        assert!(stored.network.apple_auto_refresh);
        assert_eq!(stored.apple_map_version.as_deref(), Some("10518"));
        assert_eq!(stored.map_theme, "dark");
        assert_eq!(
            stored.orm_base_url.as_deref(),
            Some("https://orm.example.net")
        );
        assert!(!stored.network.crash_reporting);
        assert!(
            !stored.network.check_for_updates,
            "the updater's key is untouched"
        );
        assert_eq!(stored.orm_controls, "toolbar");
        assert_eq!(app_settings(&stored), page);
    }
}
