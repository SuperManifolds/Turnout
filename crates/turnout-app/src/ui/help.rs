//! Help: getting Turnout into NIMBY Rails, Report a problem and About. Filled
//! in by P5e. The settings window shows it as its Help page.

use gpui_kit::{App, IntoElement, RenderOnce, Window};

const TITLE: &str = "Help";
const SUBTITLE: &str = "Get started again, guides, Report a problem and the Turnout wiki.";

/// The help page.
#[derive(IntoElement)]
pub struct HelpPage;

impl RenderOnce for HelpPage {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        super::section(TITLE, SUBTITLE, cx)
    }
}
