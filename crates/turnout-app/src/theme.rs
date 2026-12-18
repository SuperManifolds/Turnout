//! Turnout's look: a theme imitating Zed's One Light and One Dark (MIT, see
//! `assets/themes/LICENSE-one`), IBM Plex Sans (OFL, see `assets/fonts/OFL.txt`),
//! and the Lucide icons gpui-kit bundles.

use std::borrow::Cow;

use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::{App, Window};

const THEME_SET: &str = include_str!("../assets/themes/turnout.json");
const LIGHT_THEME: &str = "Turnout One Light";
const DARK_THEME: &str = "Turnout One Dark";
const FONTS: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
];

/// Registers the fonts and the theme set and follows the system appearance.
/// Call after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    let fonts = FONTS.iter().map(|font| Cow::Borrowed(*font)).collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("bundled fonts: {error}");
    }
    if let Err(error) = install_themes(cx) {
        tracing::error!("theme: {error}");
    }
    Theme::sync_system_appearance(None, cx);
}

fn install_themes(cx: &mut App) -> Result<(), String> {
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(THEME_SET)
        .map_err(|error| format!("turnout.json: {error}"))?;
    let themes = ThemeRegistry::global(cx).themes();
    let light = themes.get(LIGHT_THEME).cloned();
    let dark = themes.get(DARK_THEME).cloned();
    let (Some(light), Some(dark)) = (light, dark) else {
        return Err(format!(
            "{LIGHT_THEME} or {DARK_THEME} is missing from turnout.json"
        ));
    };
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    Ok(())
}

/// Follows the window's appearance when the system switches light and dark.
pub fn follow_appearance(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_set_names_both_themes() {
        assert!(THEME_SET.contains(LIGHT_THEME));
        assert!(THEME_SET.contains(DARK_THEME));
    }
}
