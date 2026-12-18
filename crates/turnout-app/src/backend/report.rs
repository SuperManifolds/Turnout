//! The problem report's attachments from the facade.

use gpui_kit::App;
use image::RgbaImage;
use turnout_app::map::TileMap;
use turnout_app::ui::help::report::ReportSources;

use super::Facade;

impl ReportSources for Facade {
    fn log_tail(&self) -> String {
        self.recent_log()
    }

    fn map_picture(&self, cx: &App) -> Option<RgbaImage> {
        Some(TileMap::current(cx)?.read(cx).snapshot())
    }
}
