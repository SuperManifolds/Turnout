//! The settings pages (ux-onboarding 2.6).
//!
//! The settings window lists [`SettingsCategory::ALL`] in its navigation and
//! shows a [`SettingsPages`] view, switched with
//! [`SettingsPages::set_category`]. Everything the pages read or change goes
//! through [`SettingsBackend`]. Each change is saved as it is made; typed
//! fields after a pause in typing.
//!
//! Each page is a column of titled groups, each a card of rows with the
//! control on the right. The General page's Updates group shows the
//! updater's own section, which the shell hands over with
//! [`SettingsPages::set_updates_section`]. Help is not a page: it lives in
//! the Help menus.
//!
//! [`RestartTurnout`] is dispatched for the app shell to handle: restart so a
//! new graphics card takes effect.
//!
//! Until the backend facade implements [`SettingsBackend`], the settings window
//! shows [`SettingsPage`]: each page's title.

mod backend;
pub mod launch;
pub(crate) mod layout;
pub mod model;
mod navigation;
mod pages;
#[cfg(all(test, feature = "test-support"))]
mod ui_tests;
pub mod updates;
mod view;

use gpui_kit::{App, IntoElement, RenderOnce, Window};

use crate::assets::Lucide;

#[cfg(any(test, feature = "test-support"))]
pub use backend::fake;
pub use backend::{BoxFuture, SettingsBackend};
pub use navigation::{CATEGORY_ID, NAVIGATION_WIDTH, SEARCH_ID, SEARCH_PLACEHOLDER, navigation};
pub use view::{
    AppleRefresh, AppleRefreshResult, SaveState, SettingsPages, TYPING_PAUSE, flush_pending,
};

/// The user's most recent choice, shared by Settings and Get started while the disk catches up.
#[derive(Clone, Copy)]
pub(crate) struct CrashReporting(pub bool);
impl gpui_kit::Global for CrashReporting {}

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
    /// The map theme, updates and the version.
    #[default]
    General,
    StartWithNimby,
    /// The rail overlay server and Apple Maps.
    MapData,
    GraphicsCard,
    Privacy,
}

impl SettingsCategory {
    /// Every page, in navigation order.
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::StartWithNimby,
        Self::MapData,
        Self::GraphicsCard,
        Self::Privacy,
    ];

    /// The page's name in the navigation.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::StartWithNimby => "Start with NIMBY Rails",
            Self::MapData => "Map data",
            Self::GraphicsCard => "Graphics card",
            Self::Privacy => "Privacy",
        }
    }

    /// One line under the page title saying what the page is for.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::General => "Map theme, closing the window and updates.",
            Self::StartWithNimby => "Open Turnout whenever NIMBY Rails starts from Steam.",
            Self::MapData => "Where Turnout gets railway data, and the key Apple Maps needs.",
            Self::GraphicsCard => {
                "Pick another graphics card if the overlay is slow or won't draw."
            }
            Self::Privacy => "Crash reports sent to the Turnout developer.",
        }
    }

    /// The page's icon in the navigation.
    #[must_use]
    pub fn icon(self) -> Lucide {
        match self {
            Self::General => Lucide::Settings2,
            Self::StartWithNimby => Lucide::Play,
            Self::MapData => Lucide::Database,
            Self::GraphicsCard => Lucide::Cpu,
            Self::Privacy => Lucide::EyeOff,
        }
    }

    /// Words a search for this page may use, beyond its title.
    #[must_use]
    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::General => &[
                "theme",
                "appearance",
                "dark",
                "light",
                "updates",
                "version",
                "keep running",
                "menu bar",
                "tray",
                "close",
                "quit",
            ],
            Self::StartWithNimby => &["steam", "launch options", "start", "open"],
            Self::MapData => &[
                "rail overlay server",
                "openrailwaymap",
                "address",
                "apple maps",
                "access key",
                "satellite",
            ],
            Self::GraphicsCard => &["gpu", "renderer", "slow", "restart"],
            Self::Privacy => &["crash reports", "sentry", "data"],
        }
    }

    /// Whether a search for `query` finds this page: every word of it is in
    /// the title or a keyword, ignoring case. An empty query finds every page.
    #[must_use]
    pub fn matches(self, query: &str) -> bool {
        let haystack = std::iter::once(self.title())
            .chain(self.keywords().iter().copied())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        query
            .to_lowercase()
            .split_whitespace()
            .all(|word| haystack.contains(word))
    }
}

/// A settings page without the backend: its title and purpose. The settings
/// window shows it until it holds a [`SettingsPages`].
#[derive(IntoElement)]
pub struct SettingsPage(pub SettingsCategory);

impl RenderOnce for SettingsPage {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let category = self.0;
        super::section(category.title(), category.description(), cx)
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

    #[test]
    fn search_finds_pages_by_title_and_keyword() {
        let found = |query: &str| -> Vec<SettingsCategory> {
            SettingsCategory::ALL
                .into_iter()
                .filter(|category| category.matches(query))
                .collect()
        };
        assert_eq!(found(""), SettingsCategory::ALL.to_vec());
        assert_eq!(found("Apple"), vec![SettingsCategory::MapData]);
        assert_eq!(found("graphics"), vec![SettingsCategory::GraphicsCard]);
        assert_eq!(found("dark theme"), vec![SettingsCategory::General]);
        assert_eq!(found("steam"), vec![SettingsCategory::StartWithNimby]);
        assert_eq!(found("tile cache"), Vec::new());
    }
}
