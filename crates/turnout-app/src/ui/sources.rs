//! The map sources section of the sidebar: one card per NIMBY Rails map source
//! with its layers. Filled in by P5d.

use gpui_kit::{App, IntoElement, RenderOnce, Window};

const TITLE: &str = "Your map sources";
const SUBTITLE: &str = "Each one shows up as one map source in NIMBY Rails. \
                        The maps inside it are stacked into one picture.";

/// The sidebar section under the rail overlay.
#[derive(IntoElement)]
pub struct SourcesSection;

impl RenderOnce for SourcesSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        super::section(TITLE, SUBTITLE, cx)
    }
}
