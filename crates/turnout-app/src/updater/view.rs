//! The updater's views: the title-bar chip, the consent prompt, and the Updates section of
//! Settings. The app shell decides where each goes.

use gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use turnout_app::ui::style;
use turnout_updater::{Error, RELEASES_PAGE};

use super::{AutoUpdater, CheckType, FailedStep, UpdateEvent, UpdateStatus};

/// Element ids, also what tests and the driver click.
pub(super) const CHIP_ID: &str = "update-chip";
pub(super) const INSTALL_ID: &str = "update-install";
pub(super) const LATER_ID: &str = "update-later";
pub(super) const TOGGLE_ID: &str = "check-for-updates";
pub(super) const CHECK_NOW_ID: &str = "check-for-updates-now";
pub(super) const DOWNLOAD_PAGE_ID: &str = "update-download-page";

const PROMPT_TITLE: &str = "Update Available";
const INSTALL_LABEL: &str = "Install & Restart";
const LATER_LABEL: &str = "Later";
const TOGGLE_LABEL: &str = "Check for updates";
const CHECK_NOW_LABEL: &str = "Check now";
const DOWNLOAD_PAGE_LABEL: &str = "Open the download page";
const UP_TO_DATE: &str = "You're running the latest version.";

const PROMPT_WIDTH: f32 = 360.;
const PROMPT_PADDING: f32 = 16.;
const PROMPT_GAP: f32 = 12.;
const SECTION_GAP: f32 = 8.;
const BUTTON_GAP: f32 = 8.;
const PERCENT: f32 = 100.;

/// The consent question for `version`, worded as in every earlier version.
pub(super) fn prompt_message(version: &semver::Version) -> String {
    format!("Version {version} is available. Download and install?")
}

/// The chip's text, or `None` while there is nothing to show.
pub(super) fn chip_label(status: &UpdateStatus) -> Option<String> {
    match status {
        UpdateStatus::Idle | UpdateStatus::Checking => None,
        UpdateStatus::Available { update } => Some(format!("Update to {}", update.version)),
        UpdateStatus::Downloading { version, progress } => Some(match progress {
            Some(fraction) => format!("Downloading {version} ({:.0}%)", fraction * PERCENT),
            None => format!("Downloading {version}"),
        }),
        UpdateStatus::Installing { version } | UpdateStatus::InstallerLaunched { version } => {
            Some(format!("Installing {version}"))
        }
        UpdateStatus::ReadyToRestart { version } => Some(format!("Restart to update to {version}")),
        UpdateStatus::Errored { .. } => Some("Update failed".to_owned()),
    }
}

/// One line on the state of updates for Settings.
pub(super) fn status_line(status: &UpdateStatus, up_to_date: bool) -> Option<String> {
    match status {
        UpdateStatus::Idle if up_to_date => Some(UP_TO_DATE.to_owned()),
        UpdateStatus::Idle => None,
        UpdateStatus::Checking => Some("Checking for updates".to_owned()),
        UpdateStatus::Errored { error, step } => Some(error_text(error, *step)),
        other => chip_label(other),
    }
}

fn error_text(error: &Error, step: FailedStep) -> String {
    match step {
        FailedStep::Check => format!("Couldn't check for updates: {error}"),
        FailedStep::Install => format!("Update failed: {error}"),
    }
}

/// The title-bar chip: shows an offered update, download progress, the restart, or a
/// failure. Click it to install, restart, or close the error.
pub struct UpdateChip {
    updater: Entity<AutoUpdater>,
    _observe: Subscription,
}

/// The consent prompt, shown while an update is offered.
pub struct UpdatePrompt {
    updater: Entity<AutoUpdater>,
    _observe: Subscription,
}

/// The Updates section of Settings: the toggle, "Check now", and the current state.
pub struct UpdateSettings {
    updater: Entity<AutoUpdater>,
    /// The last manual check found nothing newer.
    up_to_date: bool,
    _observe: Subscription,
    _events: Subscription,
}

/// The title-bar chip for `updater`.
pub fn chip(updater: &Entity<AutoUpdater>, cx: &mut App) -> Entity<UpdateChip> {
    cx.new(|cx| UpdateChip {
        updater: updater.clone(),
        _observe: cx.observe(updater, |_, _, cx| cx.notify()),
    })
}

/// The consent prompt for `updater`.
pub fn prompt(updater: &Entity<AutoUpdater>, cx: &mut App) -> Entity<UpdatePrompt> {
    cx.new(|cx| UpdatePrompt {
        updater: updater.clone(),
        _observe: cx.observe(updater, |_, _, cx| cx.notify()),
    })
}

/// The Updates section of Settings for `updater`.
pub fn settings_section(updater: &Entity<AutoUpdater>, cx: &mut App) -> Entity<UpdateSettings> {
    cx.new(|cx| UpdateSettings {
        updater: updater.clone(),
        up_to_date: false,
        _observe: cx.observe(updater, |this: &mut UpdateSettings, _, cx| {
            this.up_to_date = false;
            cx.notify();
        }),
        _events: cx.subscribe(updater, |this: &mut UpdateSettings, _, event, cx| {
            if *event == UpdateEvent::UpToDate {
                this.up_to_date = true;
                cx.notify();
            }
        }),
    })
}

/// A click handler that runs `action` on the updater.
fn on_updater(
    updater: &Entity<AutoUpdater>,
    action: fn(&mut AutoUpdater, &mut Context<AutoUpdater>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let updater = updater.clone();
    move |_, _, cx| updater.update(cx, action)
}

impl Render for UpdateChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.updater.read(cx).status();
        let Some(label) = chip_label(status) else {
            return div();
        };
        let mut button = Button::new(CHIP_ID).label(label).small();
        button = match status {
            UpdateStatus::Available { .. } => button
                .primary()
                .on_click(on_updater(&self.updater, AutoUpdater::install)),
            UpdateStatus::ReadyToRestart { .. } => button
                .primary()
                .on_click(on_updater(&self.updater, AutoUpdater::restart_to_update)),
            UpdateStatus::Errored { error, step } => button
                .danger()
                .tooltip(error_text(error, *step))
                .on_click(on_updater(&self.updater, AutoUpdater::dismiss)),
            _ => button.ghost().loading(true),
        };
        div().child(button)
    }
}

impl Render for UpdatePrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let UpdateStatus::Available { update } = self.updater.read(cx).status() else {
            return div();
        };
        div()
            .w(px(PROMPT_WIDTH))
            .p(px(PROMPT_PADDING))
            .flex()
            .flex_col()
            .gap(px(PROMPT_GAP))
            .bg(style::raised(cx))
            .border_1()
            .border_color(style::hairline(cx))
            .rounded(px(style::RADIUS_CARD))
            .shadow_lg()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(PROMPT_TITLE),
            )
            .child(div().child(prompt_message(&update.version)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(BUTTON_GAP))
                    .child(
                        Button::new(LATER_ID)
                            .label(LATER_LABEL)
                            .outline()
                            .on_click(on_updater(&self.updater, AutoUpdater::dismiss)),
                    )
                    .child(
                        Button::new(INSTALL_ID)
                            .label(INSTALL_LABEL)
                            .primary()
                            .on_click(on_updater(&self.updater, AutoUpdater::install)),
                    ),
            )
    }
}

impl Render for UpdateSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let updater = self.updater.read(cx);
        let status = updater.status();
        let checking = matches!(status, UpdateStatus::Checking);
        let manual_download = matches!(
            status,
            UpdateStatus::Errored { error, .. } if matches!(**error, Error::ManualUpdate(_))
        );
        let line = status_line(status, self.up_to_date);
        let version = format!("Turnout {}", updater.current_version());
        let enabled = updater.enabled();
        let muted = cx.theme().muted_foreground;
        let toggle_target = self.updater.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(SECTION_GAP))
            .child(
                Switch::new(TOGGLE_ID)
                    .label(TOGGLE_LABEL)
                    .checked(enabled)
                    .on_click(move |checked, _, cx| {
                        let checked = *checked;
                        toggle_target.update(cx, |updater, cx| updater.set_enabled(checked, cx));
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(BUTTON_GAP))
                    .child(
                        Button::new(CHECK_NOW_ID)
                            .label(CHECK_NOW_LABEL)
                            .small()
                            .outline()
                            .loading(checking)
                            .on_click(on_updater(&self.updater, |updater, cx| {
                                updater.poll(CheckType::Manual, cx);
                            })),
                    )
                    .when(manual_download, |row| {
                        row.child(
                            Button::new(DOWNLOAD_PAGE_ID)
                                .label(DOWNLOAD_PAGE_LABEL)
                                .small()
                                .outline()
                                .on_click(|_, _, cx| cx.open_url(RELEASES_PAGE)),
                        )
                    }),
            )
            .when_some(line, |section, line| {
                section.child(div().text_color(muted).child(SharedString::from(line)))
            })
            .child(div().text_color(muted).child(version))
    }
}
