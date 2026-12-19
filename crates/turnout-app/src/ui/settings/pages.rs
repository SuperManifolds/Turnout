//! How each settings page draws. State and saving live in `view.rs`.

use gpui_kit::base::{Radio, RadioGroup};
use gpui_kit::component::input::Input;
use gpui_kit::component::select::Select;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, IconName, Sizable, v_flex};
use gpui_kit::{
    AnyElement, App, Context, ElementId, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Window, div, px,
};

use super::layout;
use super::model::{ServerCheck, automatic_gpu_label, missing_gpu};
use super::view::{AppleRefresh, SaveState, SettingsPages};
use super::{RestartTurnout, SettingsCategory};
use crate::ui::alert::Alert;
use crate::ui::style::{self, ButtonRole};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const SAVED: &str = "Saved";
const SAVE_FAILED: &str = "Couldn't save your settings";

const KEEP_RUNNING_TITLE: &str = if cfg!(target_os = "macos") {
    "Keep running in the menu bar"
} else {
    "Keep running in the system tray"
};
const KEEP_RUNNING_DESCRIPTION: &str = "Keep serving maps to NIMBY Rails when you close the main window. Turn this off to quit on close.";
const THEME_WIDTH: f32 = 170.0;
const THEME_STACK_WIDTH: f32 = 680.0;
const THEME_TITLE: &str = "Map theme";
const THEME_DESCRIPTION: &str = "The look of Turnout's own map. The rail overlay's colours in the game are set under Rail overlay > Customize.";

const SERVER_TITLE: &str = "Server address";
const SERVER_DESCRIPTION: &str = "Where Turnout gets OpenRailwayMap's railway data. Leave it empty to use orm.sorlie.io. A new address is saved only after the server check succeeds.";
const SERVER_CHECKING: &str = "Checking the server…";
const SERVER_WORKS: &str = "This server works.";

const GPU_LOADING: &str = "Looking for graphics cards…";
const GPU_RESTART: &str = "Restart Turnout to use the new graphics card.";
const RESTART_NOW: &str = "Restart now";

const APPLE_AUTO_TITLE: &str = "Fetch the key automatically";
const APPLE_AUTO_DESCRIPTION: &str = "Apple Maps and Apple satellite photos need an access key from Apple's map website. Turnout can fetch a fresh one by itself before the old one runs out.";
const APPLE_REFRESH_TITLE: &str = "Fetch a new key now";
const APPLE_REFRESH_DESCRIPTION: &str = "Try this if Apple maps stop loading.";
const APPLE_REFRESH_LABEL: &str = "Fetch now";
const APPLE_REFRESHING: &str = "Fetching a new key…";
const APPLE_REFRESHED: &str = "Turnout has a new key.";
const APPLE_KEY_TITLE: &str = "Access key";
const APPLE_KEY_DESCRIPTION: &str = "The accessKey value from Apple's map website.";
const APPLE_MAP_VERSION_TITLE: &str = "Map version";
const APPLE_MAP_VERSION_DESCRIPTION: &str = "The v= value of Apple's map tiles.";
const APPLE_SATELLITE_VERSION_TITLE: &str = "Satellite version";
const APPLE_SATELLITE_VERSION_DESCRIPTION: &str = "The v= value of Apple's satellite tiles.";

const CRASH_TITLE: &str = "Send crash reports";
const CRASH_DESCRIPTION: &str = "Send crashes, panics and errors to the Turnout developer through Sentry. Reports can include a crash dump, recent log lines, system and graphics card details. Each run also sends session data to measure crash rates by version. Changes take effect on restart.";

const VERSION_TITLE: &str = "Version";

const GROUPS_GAP: f32 = 20.0;

const APPEARANCE_GROUP: &str = "Appearance and behavior";
const UPDATES_GROUP: &str = "Updates";
const LAUNCH_GROUP: &str = "Steam launch options";
const SERVER_GROUP: &str = "Rail overlay server";
const APPLE_GROUP: &str = "Apple Maps";
const GPU_GROUP: &str = "Rail overlay drawing";
const PRIVACY_GROUP: &str = "Crash reports";

/// Element ids of the groups, used by the tests and the driver.
pub const APPEARANCE_ID: &str = "settings-group-appearance";
pub const UPDATES_ID: &str = "settings-group-updates";
pub const LAUNCH_ID: &str = "settings-group-launch";
pub const SERVER_ID: &str = "settings-group-server";
pub const APPLE_ID: &str = "settings-group-apple";
pub const GPU_ID: &str = "settings-group-gpu";
pub const PRIVACY_ID: &str = "settings-group-privacy";
const INPUT_WIDTH: f32 = 420.0;

impl Render for SettingsPages {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let category = self.category;
        let status = self.render_save_state(cx);
        let page = layout::page(category.title(), category.description(), status, cx);
        let groups = match category {
            SettingsCategory::General => vec![
                layout::group(
                    APPEARANCE_ID,
                    APPEARANCE_GROUP,
                    vec![
                        self.render_general(window, cx),
                        self.render_keep_running(cx),
                    ],
                    cx,
                ),
                layout::group(UPDATES_ID, UPDATES_GROUP, self.render_updates(cx), cx),
            ],
            SettingsCategory::StartWithNimby => vec![layout::group(
                LAUNCH_ID,
                LAUNCH_GROUP,
                self.launch
                    .iter()
                    .cloned()
                    .map(|card| div().py(px(style::SPACE_LG)).child(card).into_any_element())
                    .collect(),
                cx,
            )],
            SettingsCategory::MapData => vec![
                layout::group(SERVER_ID, SERVER_GROUP, vec![self.render_server(cx)], cx),
                layout::group(APPLE_ID, APPLE_GROUP, self.render_apple(cx), cx),
            ],
            SettingsCategory::GraphicsCard => {
                vec![layout::group(
                    GPU_ID,
                    GPU_GROUP,
                    vec![self.render_gpu(cx)],
                    cx,
                )]
            }
            SettingsCategory::Privacy => vec![layout::group(
                PRIVACY_ID,
                PRIVACY_GROUP,
                vec![self.render_privacy(cx)],
                cx,
            )],
        };
        div()
            .id("settings-pages")
            .w_full()
            .min_w_0()
            .child(page.child(v_flex().w_full().gap(px(GROUPS_GAP)).children(groups)))
    }
}

impl SettingsPages {
    fn render_save_state(&self, cx: &App) -> Option<AnyElement> {
        match &self.save_state {
            SaveState::Untouched => None,
            SaveState::Saved => {
                Some(layout::confirmation("settings-saved", SAVED, cx).into_any_element())
            }
            SaveState::Failed(error) => Some(
                layout::problem(
                    "settings-save-failed",
                    format!("{SAVE_FAILED}: {error}"),
                    cx,
                )
                .into_any_element(),
            ),
        }
    }

    fn render_general(&self, window: &Window, cx: &App) -> AnyElement {
        let themes = div().w(px(THEME_WIDTH)).child(
            Select::new(&self.theme)
                .id("map-theme")
                .accessibility_label(THEME_TITLE)
                .small(),
        );
        if window.viewport_size().width < px(THEME_STACK_WIDTH) {
            layout::stacked_row(THEME_TITLE, THEME_DESCRIPTION, themes, cx).into_any_element()
        } else {
            layout::row(THEME_TITLE, THEME_DESCRIPTION, themes, cx).into_any_element()
        }
    }

    fn render_keep_running(&self, cx: &mut Context<Self>) -> AnyElement {
        let switch = Switch::new("keep-running")
            .checked(self.settings.keep_running)
            .accessibility_label(KEEP_RUNNING_TITLE)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_keep_running(*on, cx)));
        layout::row(KEEP_RUNNING_TITLE, KEEP_RUNNING_DESCRIPTION, switch, cx).into_any_element()
    }

    fn render_server(&self, cx: &mut Context<Self>) -> AnyElement {
        let check = match &self.server_check {
            ServerCheck::Idle => None,
            ServerCheck::Checking => {
                Some(layout::status("orm-base-checking", SERVER_CHECKING, cx).into_any_element())
            }
            ServerCheck::Works => {
                Some(layout::confirmation("orm-base-works", SERVER_WORKS, cx).into_any_element())
            }
            ServerCheck::Problem(problem) => {
                Some(layout::problem("orm-base-problem", problem.clone(), cx).into_any_element())
            }
        };
        let body = v_flex()
            .gap_2()
            .child(
                div().w_full().max_w(px(INPUT_WIDTH)).child(
                    Input::new(&self.orm_base)
                        .id("orm-base-url")
                        .aria_label(SERVER_TITLE),
                ),
            )
            .children(check);
        layout::stacked_row(SERVER_TITLE, SERVER_DESCRIPTION, body, cx).into_any_element()
    }

    fn render_gpu(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(adapters) = &self.gpus else {
            let loading = layout::status("gpu-loading", GPU_LOADING, cx);
            return div()
                .py(px(style::SPACE_LG))
                .child(loading)
                .into_any_element();
        };
        let saved = self.settings.gpu_adapter.clone();
        let missing = missing_gpu(saved.as_deref(), adapters);
        let mut choices: Vec<(ElementId, String, Option<String>)> =
            vec![("gpu-automatic".into(), automatic_gpu_label(adapters), None)];
        choices.extend(adapters.iter().enumerate().map(|(index, adapter)| {
            (
                ("gpu", index).into(),
                adapter.label(),
                Some(adapter.name.clone()),
            )
        }));
        if let Some(label) = missing {
            choices.push(("gpu-missing".into(), label, saved.clone()));
        }
        let group = RadioGroup::new("gpu-adapter")
            .flex()
            .flex_col()
            .gap(px(style::SPACE_SM))
            .children(choices.into_iter().map(|(id, label, value)| {
                let checked = value == saved;
                let pages = cx.entity();
                Radio::new(id)
                    .accessibility_label(label.clone())
                    .checked(checked)
                    .flex()
                    .items_center()
                    .gap(px(style::SPACE_MD))
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .rounded(px(style::RADIUS_CONTROL))
                    .focus(|s| s.border_color(style::selected_border(cx)))
                    .child(style::radio_dot(checked, cx))
                    .child(div().flex_1().min_w_0().child(label))
                    .on_change(move |_, _, _, cx| {
                        pages.update(cx, |pages, cx| pages.set_gpu(value.clone(), cx));
                    })
            }));
        let restart = self.gpu_needs_restart().then(|| {
            Alert::info("gpu-restart", GPU_RESTART).action(
                style::button("gpu-restart-now", ButtonRole::Primary, RESTART_NOW, cx).on_click(
                    |_, window, cx| {
                        window.dispatch_action(Box::new(RestartTurnout), cx);
                    },
                ),
            )
        });
        let body = v_flex().gap_3().child(group).children(restart);
        body.py(px(style::SPACE_LG)).into_any_element()
    }

    fn render_apple(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let auto = self.settings.apple.auto_refresh;
        let switch = Switch::new("apple-auto-refresh")
            .checked(auto)
            .accessibility_label(APPLE_AUTO_TITLE)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_apple_auto_refresh(*on, cx)));
        let refreshing = self.apple_refresh == AppleRefresh::Refreshing;
        let refresh_status = match &self.apple_refresh {
            AppleRefresh::Idle => None,
            AppleRefresh::Refreshing => {
                Some(layout::status("apple-refreshing", APPLE_REFRESHING, cx).into_any_element())
            }
            AppleRefresh::Refreshed => Some(
                layout::confirmation("apple-refreshed", APPLE_REFRESHED, cx).into_any_element(),
            ),
            AppleRefresh::Failed(error) => {
                Some(layout::problem("apple-refresh-failed", error.clone(), cx).into_any_element())
            }
        };
        let refresh = v_flex()
            .items_end()
            .gap_1()
            .child(
                style::button(
                    "apple-refresh-now",
                    ButtonRole::Secondary,
                    APPLE_REFRESH_LABEL,
                    cx,
                )
                .icon(IconName::RefreshCw)
                .loading(refreshing)
                .disabled(refreshing)
                .on_click(cx.listener(|this, _, window, cx| this.refresh_apple_key(window, cx))),
            )
            .children(refresh_status);
        let mut rows = vec![
            layout::row(APPLE_AUTO_TITLE, APPLE_AUTO_DESCRIPTION, switch, cx).into_any_element(),
            layout::row(APPLE_REFRESH_TITLE, APPLE_REFRESH_DESCRIPTION, refresh, cx)
                .into_any_element(),
        ];
        if !auto {
            rows.extend([
                text_row(
                    APPLE_KEY_TITLE,
                    APPLE_KEY_DESCRIPTION,
                    Input::new(&self.apple_key).id("apple-access-key"),
                    cx,
                ),
                text_row(
                    APPLE_MAP_VERSION_TITLE,
                    APPLE_MAP_VERSION_DESCRIPTION,
                    Input::new(&self.apple_map_version).id("apple-map-version"),
                    cx,
                ),
                text_row(
                    APPLE_SATELLITE_VERSION_TITLE,
                    APPLE_SATELLITE_VERSION_DESCRIPTION,
                    Input::new(&self.apple_satellite_version).id("apple-satellite-version"),
                    cx,
                ),
            ]);
        }
        rows
    }

    fn render_privacy(&self, cx: &mut Context<Self>) -> AnyElement {
        let switch = Switch::new("crash-reporting")
            .checked(self.settings.crash_reporting)
            .accessibility_label(CRASH_TITLE)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_crash_reporting(*on, cx)));
        layout::row(CRASH_TITLE, CRASH_DESCRIPTION, switch, cx).into_any_element()
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(section) = &self.updates {
            return vec![section.clone().into_any_element()];
        }
        let version = layout::row(
            VERSION_TITLE,
            format!("This is Turnout {VERSION}."),
            div(),
            cx,
        );
        vec![version.into_any_element()]
    }
}

fn text_row(title: &'static str, description: &'static str, input: Input, cx: &App) -> AnyElement {
    layout::stacked_row(
        title,
        description,
        div()
            .w_full()
            .max_w(px(INPUT_WIDTH))
            .child(input.aria_label(title)),
        cx,
    )
    .into_any_element()
}
