//! The first-run guide, shown in place of the sidebar until it is finished.
//! Driven by the `onboarding_v3` setting in P5f.

use gpui_kit::{App, IntoElement, RenderOnce, Window};

const TITLE: &str = "Get started";
const SUBTITLE: &str = "Six short steps from here to OpenRailwayMap in NIMBY Rails.";

/// Whether the sidebar shows the guide instead of its sections.
pub fn is_active(_cx: &App) -> bool {
    false
}

/// The guide.
#[derive(IntoElement)]
pub struct GetStarted;

impl RenderOnce for GetStarted {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        super::section(TITLE, SUBTITLE, cx)
    }
}
