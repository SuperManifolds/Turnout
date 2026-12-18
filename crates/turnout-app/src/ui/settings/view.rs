//! The settings pages as one view: it loads the settings from the backend,
//! keeps them while the window is open and saves each change as it is made.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AnyView, AppContext, Context, Entity, Subscription, Task, Window};

use super::SettingsCategory;
use super::backend::SettingsBackend;
use super::launch::LaunchOptionsCard;
use super::model::{AppSettings, GpuAdapter, MapTheme, ServerCheck, optional_text};

/// The pause after the last keystroke before a typed setting is saved and, for
/// the server address, checked.
pub const TYPING_PAUSE: Duration = Duration::from_millis(800);

/// Whether the last change reached the store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SaveState {
    #[default]
    Untouched,
    Saved,
    Failed(String),
}

/// Result of a background Apple Maps key refresh, for open settings windows.
pub struct AppleRefreshResult(pub Result<(), String>);

impl gpui_kit::Global for AppleRefreshResult {}

/// The state of the "Refresh now" Apple Maps key button.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AppleRefresh {
    #[default]
    Idle,
    Refreshing,
    Refreshed,
    Failed(String),
}

/// A text field the pages save after a pause in typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextField {
    OrmBase,
    AppleKey,
    AppleMapVersion,
    AppleSatelliteVersion,
}

/// Every settings page. The settings window shows the page for
/// [`SettingsPages::category`] next to its navigation.
pub struct SettingsPages {
    pub(super) backend: Rc<dyn SettingsBackend>,
    pub(super) category: SettingsCategory,
    pub(super) settings: AppSettings,
    pub(super) save_state: SaveState,
    pub(super) orm_base: Entity<InputState>,
    pub(super) server_check: ServerCheck,
    pub(super) apple_key: Entity<InputState>,
    pub(super) apple_map_version: Entity<InputState>,
    pub(super) apple_satellite_version: Entity<InputState>,
    pub(super) apple_refresh: AppleRefresh,
    /// `None` until the backend has listed them.
    pub(super) gpus: Option<Vec<GpuAdapter>>,
    /// The graphics card the rail overlay is drawing with in this run.
    pub(super) running_gpu: Option<String>,
    pub(super) launch: Entity<LaunchOptionsCard>,
    /// The updater's own section of the General page (`updater::settings_section`).
    pub(super) updates: Option<AnyView>,
    pending_save: Option<Task<()>>,
    server_check_task: Option<Task<()>>,
    background: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsPages {
    pub fn new(
        backend: Rc<dyn SettingsBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = backend.settings();
        let orm_base = text_input(
            settings.orm_base_url.as_deref(),
            Some(super::model::DEFAULT_ORM_BASE),
            window,
            cx,
        );
        let apple_key = text_input(settings.apple.access_key.as_deref(), None, window, cx);
        let apple_map_version = text_input(settings.apple.map_version.as_deref(), None, window, cx);
        let apple_satellite_version = text_input(
            settings.apple.satellite_version.as_deref(),
            None,
            window,
            cx,
        );
        let mut subscriptions: Vec<_> = [
            (&orm_base, TextField::OrmBase),
            (&apple_key, TextField::AppleKey),
            (&apple_map_version, TextField::AppleMapVersion),
            (&apple_satellite_version, TextField::AppleSatelliteVersion),
        ]
        .into_iter()
        .map(|(input, field)| {
            cx.subscribe_in(input, window, move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.text_changed(field, cx);
                }
            })
        })
        .collect();
        subscriptions.push(cx.observe_global_in::<AppleRefreshResult>(
            window,
            |this, window, cx| {
                if this.settings.apple.auto_refresh {
                    let result = cx.global::<AppleRefreshResult>().0.clone();
                    this.apple_refreshed(result, window, cx);
                }
            },
        ));
        let launch = cx.new(|_| LaunchOptionsCard::new(backend.launch_setup()));
        let mut pages = Self {
            running_gpu: settings.gpu_adapter.clone(),
            backend,
            category: SettingsCategory::default(),
            settings,
            save_state: SaveState::Untouched,
            orm_base,
            server_check: ServerCheck::Idle,
            apple_key,
            apple_map_version,
            apple_satellite_version,
            apple_refresh: AppleRefresh::Idle,
            gpus: None,
            launch,
            updates: None,
            pending_save: None,
            server_check_task: None,
            background: Vec::new(),
            _subscriptions: subscriptions,
        };
        pages.load_gpus(cx);
        pages.check_server(cx);
        pages
    }

    /// The page on show.
    #[must_use]
    pub fn category(&self) -> SettingsCategory {
        self.category
    }

    /// Shows `category`.
    pub fn set_category(&mut self, category: SettingsCategory, cx: &mut Context<Self>) {
        self.category = category;
        cx.notify();
    }

    /// Shows the updater's section ("Check for updates", Check now) on the
    /// General page.
    pub fn set_updates_section(&mut self, section: AnyView, cx: &mut Context<Self>) {
        self.updates = Some(section);
        cx.notify();
    }

    /// The settings as the pages hold them, including edits waiting for a
    /// pause in typing.
    #[must_use]
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// Writes the settings now. Typed fields are saved after [`TYPING_PAUSE`];
    /// everything else on change.
    fn save(&mut self, cx: &mut Context<Self>) {
        self.pending_save = None;
        self.save_state = match self.backend.save_settings(&self.settings) {
            Ok(()) => SaveState::Saved,
            Err(error) => SaveState::Failed(error),
        };
        cx.notify();
    }

    pub(super) fn set_keep_running(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.keep_running = on;
        self.save(cx);
    }

    pub(super) fn set_theme(&mut self, theme: MapTheme, cx: &mut Context<Self>) {
        self.settings.map_theme = theme;
        self.save(cx);
    }

    pub(super) fn set_gpu(&mut self, adapter: Option<String>, cx: &mut Context<Self>) {
        self.settings.gpu_adapter = adapter;
        self.save(cx);
    }

    pub(super) fn set_apple_auto_refresh(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.apple.auto_refresh = on;
        self.save(cx);
    }

    pub(super) fn set_crash_reporting(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.crash_reporting = on;
        self.save(cx);
    }

    /// Whether the rail overlay needs a restart to use the chosen card.
    #[must_use]
    pub fn gpu_needs_restart(&self) -> bool {
        self.settings.gpu_adapter != self.running_gpu
    }

    fn text_changed(&mut self, field: TextField, cx: &mut Context<Self>) {
        let input = match field {
            TextField::OrmBase => &self.orm_base,
            TextField::AppleKey => &self.apple_key,
            TextField::AppleMapVersion => &self.apple_map_version,
            TextField::AppleSatelliteVersion => &self.apple_satellite_version,
        };
        let value = optional_text(&input.read(cx).value());
        let slot = match field {
            TextField::OrmBase => &mut self.settings.orm_base_url,
            TextField::AppleKey => &mut self.settings.apple.access_key,
            TextField::AppleMapVersion => &mut self.settings.apple.map_version,
            TextField::AppleSatelliteVersion => &mut self.settings.apple.satellite_version,
        };
        if *slot == value {
            return;
        }
        *slot = value;
        if field == TextField::OrmBase {
            self.server_check = ServerCheck::Idle;
            self.server_check_task = None;
        }
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                this.save(cx);
                if field == TextField::OrmBase {
                    this.check_server(cx);
                }
            });
        }));
        cx.notify();
    }

    /// Runs the #165 check on the saved server address. An empty field uses
    /// the default server, which needs no check.
    fn check_server(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.settings.orm_base_url.clone() else {
            self.server_check = ServerCheck::Idle;
            return;
        };
        self.server_check = ServerCheck::Checking;
        let check = self.backend.check_orm_base(&url);
        self.server_check_task = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings.orm_base_url.as_deref() != Some(url.as_str()) {
                    return;
                }
                this.server_check = match result {
                    Ok(()) => ServerCheck::Works,
                    Err(problem) => ServerCheck::Problem(problem),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn load_gpus(&mut self, cx: &mut Context<Self>) {
        let adapters = self.backend.gpu_adapters();
        self.background.push(cx.spawn(async move |this, cx| {
            let adapters = adapters.await;
            let _ = this.update(cx, |this, cx| {
                this.gpus = Some(adapters);
                cx.notify();
            });
        }));
    }

    /// Fetches a fresh Apple Maps key and shows the values the backend saved.
    pub(super) fn refresh_apple_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.apple_refresh == AppleRefresh::Refreshing {
            return;
        }
        self.apple_refresh = AppleRefresh::Refreshing;
        let refresh = self.backend.refresh_apple_key();
        self.background
            .push(cx.spawn_in(window, async move |this, cx| {
                let result = refresh.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.apple_refreshed(result, window, cx);
                });
            }));
        cx.notify();
    }

    fn apple_refreshed(
        &mut self,
        result: Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = result {
            self.apple_refresh = AppleRefresh::Failed(error);
            cx.notify();
            return;
        }
        let apple = self.backend.settings().apple;
        for (input, value) in [
            (&self.apple_key, &apple.access_key),
            (&self.apple_map_version, &apple.map_version),
            (&self.apple_satellite_version, &apple.satellite_version),
        ] {
            let text = value.clone().unwrap_or_default();
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        self.settings.apple.access_key = apple.access_key;
        self.settings.apple.map_version = apple.map_version;
        self.settings.apple.satellite_version = apple.satellite_version;
        self.apple_refresh = AppleRefresh::Refreshed;
        cx.notify();
    }
}

fn text_input(
    value: Option<&str>,
    placeholder: Option<&'static str>,
    window: &mut Window,
    cx: &mut Context<SettingsPages>,
) -> Entity<InputState> {
    let value = value.unwrap_or_default().to_owned();
    cx.new(|cx| {
        let input = InputState::new(window, cx).default_value(value);
        match placeholder {
            Some(placeholder) => input.placeholder(placeholder),
            None => input,
        }
    })
}
