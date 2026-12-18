//! The problem report's attachments from the facade.

use gpui_kit::App;
use image::RgbaImage;
use turnout_app::ui::help::report::ReportSources;

use super::Facade;

impl ReportSources for Facade {
    fn log_tail(&self) -> String {
        self.recent_log()
    }

    /// The map has no picture of itself yet, so reports go without one.
    fn map_picture(&self, _: &App) -> Option<RgbaImage> {
        None
    }
}
