//! The views inside Turnout's windows:
//! - [`workspace`]: the main window's page tabs and the panel beside the map.
//! - [`rail`]: the Rail overlay page and its Customize sub-page.
//! - [`sources`]: the Map sources page and its inspector.
//! - [`get_started`]: the first-run guide, on its own page.
//! - [`notices`]: problems, each on the page it concerns.
//! - [`settings`]: the settings pages.
//! - [`help`]: help, About and Report a problem.
//! - [`guides`]: Help's guides to NIMBY Rails.
//!
//! The map widget lives in `crate::map` (P5b) and fills the main window's map
//! area. Every view draws with [`style`]'s tokens and shows problems with
//! [`alert`].

pub mod alert;
pub mod get_started;
pub mod guides;
pub mod help;
pub mod notices;
pub mod rail;
pub mod settings;
pub mod sources;
pub mod style;
pub mod workspace;

use gpui_kit::{App, Div, SharedString};

/// A titled block with a one-line explanation under the title, the shape every
/// sidebar section and settings page starts with.
pub fn section(title: impl Into<SharedString>, subtitle: impl Into<SharedString>, cx: &App) -> Div {
    style::heading(title, subtitle, cx)
}
