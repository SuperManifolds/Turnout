//! The app's asset source: gpui-kit's default icon bundle plus the Lucide
//! icons Turnout's views use beyond it ([`Lucide`]). The app and every example
//! register [`Assets`].

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

pub const APP_ICON: &str = "icons/turnout.png";

/// The full Lucide catalog's names. Only the ones in [`ExtraIcons`] and
/// gpui-kit's default bundle are served.
pub use gpui_kit::assets::IconName as Lucide;

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        TrainTrack,
        TrainFront,
        Lock,
        Layers,
        Flag,
        SlidersHorizontal,
        Scan,
        Shapes,
        FileImage,
        FolderInput,
        FileBraces,
        Database,
        Server,
        Grid2x2,
        Link,
        CircleQuestionMark,
        Pencil,
        Trash,
    ]
);

/// gpui-kit's default icons and [`ExtraIcons`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON {
            return Ok(Some(Cow::Borrowed(include_bytes!("../icons/128x128.png"))));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_and_default_icons_both_load() {
        for icon in [Lucide::TrainTrack, Lucide::SlidersHorizontal, Lucide::Check] {
            let bytes = Assets.load(&icon.path()).expect("the source answers");
            assert!(bytes.is_some_and(|bytes| !bytes.is_empty()), "{icon:?}");
        }
    }
}
