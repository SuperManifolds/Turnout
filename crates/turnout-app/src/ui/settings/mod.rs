//! The settings pages (ux-onboarding 2.6).
//!
//! The settings window lists [`SettingsCategory::ALL`] in its navigation and
//! shows a [`SettingsPages`] view, switched with
//! [`SettingsPages::set_category`]. Everything the pages read or change goes
//! through [`SettingsBackend`]. Each change is saved as it is made; typed
//! fields after a pause in typing.
//!
//! The Updates page shows the updater's own section, which the shell hands
//! over with [`SettingsPages::set_updates_section`].
//!
//! [`RestartTurnout`] is dispatched for the app shell to handle: restart so a
//! new graphics card takes effect.
//!
//! Until the backend facade implements [`SettingsBackend`], the settings window
//! shows [`SettingsPage`]: each page's title, and the help page.

mod backend;
pub mod launch;
pub(crate) mod layout;
pub mod model;
mod navigation;
mod pages;
#[cfg(all(test, feature = "test-support"))]
mod ui_tests;
mod view;

use gpui_kit::component::IconName;
use gpui_kit::{AnyElement, App, IntoElement, RenderOnce, Window};

#[cfg(any(test, feature = "test-support"))]
pub use backend::fake;
pub use backend::{BoxFuture, SettingsBackend};
pub use navigation::{CATEGORY_ID, NAVIGATION_WIDTH, navigation};
pub use view::{AppleRefresh, SaveState, SettingsPages, TYPING_PAUSE};

gpui_kit::actions!(
    turnout_settings,
    [
        /// Restart Turnout, so a setting read at startup takes effect.
        RestartTurnout,
    ]
);

/// One page of the settings window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsCategory {
    #[default]
    General,
    StartWithNimby,
    RailOverlayServer,
    GraphicsCard,
    AppleMaps,
    Privacy,
    Updates,
    Help,
}

impl SettingsCategory {
    /// Every page, in navigation order.
    pub const ALL: [Self; 8] = [
        Self::General,
        Self::StartWithNimby,
        Self::RailOverlayServer,
        Self::GraphicsCard,
        Self::AppleMaps,
        Self::Privacy,
        Self::Updates,
        Self::Help,
    ];

    /// The page's name in the navigation.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::StartWithNimby => "Start with NIMBY Rails",
            Self::RailOverlayServer => "Rail overlay server",
            Self::GraphicsCard => "Graphics card",
            Self::AppleMaps => "Apple Maps",
            Self::Privacy => "Privacy",
            Self::Updates => "Updates",
            Self::Help => "Help",
        }
    }

    /// One line under the page title saying what the page is for.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::General => "How Turnout looks.",
            Self::StartWithNimby => "Open Turnout whenever NIMBY Rails starts from Steam.",
            Self::RailOverlayServer => "Where Turnout gets OpenRailwayMap's railway data.",
            Self::GraphicsCard => "The graphics card Turnout draws the rail overlay with.",
            Self::AppleMaps => "Apple Maps and Apple satellite photos need an access key.",
            Self::Privacy => "Crash reports sent to the Turnout developer.",
            Self::Updates => "How Turnout checks for new versions.",
            Self::Help => "Guides, Report a problem and the Turnout wiki.",
        }
    }

    /// The page's icon in the navigation.
    #[must_use]
    pub fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Palette,
            Self::StartWithNimby => IconName::Play,
            Self::RailOverlayServer => IconName::Network,
            Self::GraphicsCard => IconName::Cpu,
            Self::AppleMaps => IconName::Map,
            Self::Privacy => IconName::EyeOff,
            Self::Updates => IconName::RefreshCw,
            Self::Help => IconName::BookOpen,
        }
    }
}

/// A settings page without the backend: its title and purpose, or the help
/// page. The settings window shows it until it holds a [`SettingsPages`].
#[derive(IntoElement)]
pub struct SettingsPage(pub SettingsCategory);

impl RenderOnce for SettingsPage {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let category = self.0;
        let body: AnyElement = match category {
            SettingsCategory::Help => super::help::HelpPage::new().into_any_element(),
            _ => super::section(category.title(), category.description(), cx).into_any_element(),
        };
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_category_has_its_own_title() {
        let mut titles: Vec<_> = SettingsCategory::ALL.iter().map(|c| c.title()).collect();
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), SettingsCategory::ALL.len());
    }
}
