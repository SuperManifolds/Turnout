//! The views inside Turnout's windows. Each later phase fills one module and
//! leaves the window layouts alone:
//! - [`rail`]: the rail overlay section of the sidebar (P5c).
//! - [`sources`]: the map sources section of the sidebar (P5d).
//! - [`settings`]: the settings pages (P5e).
//! - [`help`]: help, About and Report a problem (P5e).
//! - [`get_started`]: the first-run guide that replaces the sidebar (P5f).
//! - [`notices`]: problems and cards above the sidebar's sections (P5f).
//! - [`guides`]: Help's guides to NIMBY Rails (P5f).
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
