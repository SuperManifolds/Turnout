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
//! area.

pub mod get_started;
pub mod guides;
pub mod help;
pub mod notices;
pub mod rail;
pub mod settings;
pub mod sources;
pub mod workspace;

use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::{App, Div, FontWeight, ParentElement, SharedString, Styled, div, px};

const SECTION_GAP: f32 = 4.0;

/// A titled block with a one-line explanation under the title, the shape every
/// sidebar section and settings page starts with.
pub fn section(title: impl Into<SharedString>, subtitle: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .gap(px(SECTION_GAP))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(subtitle.into()),
        )
}
