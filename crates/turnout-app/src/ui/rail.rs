//! The rail overlay section of the sidebar: presets, Customize, "Copy link for
//! NIMBY Rails" and the links copied so far. Filled in by P5c.

use gpui_kit::{App, IntoElement, RenderOnce, Window};

const TITLE: &str = "Rail overlay";
const SUBTITLE: &str = "OpenRailwayMap, drawn on your computer";

/// The sidebar section the main window shows first.
#[derive(IntoElement)]
pub struct RailSection;

impl RenderOnce for RailSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        super::section(TITLE, SUBTITLE, cx)
    }
}
