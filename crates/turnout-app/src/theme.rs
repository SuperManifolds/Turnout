//! Turnout's look: the light and dark theme in `assets/themes/turnout.json`
//! (neutral surfaces, one blue accent, separate warning and error colours),
//! IBM Plex Sans (OFL, see `assets/fonts/OFL.txt`) and the Lucide icons
//! gpui-kit bundles. The spacing, type and radius scales the views share are
//! in `ui::style`.
//!
//! The app and every example call [`init`], so screenshots of an example look
//! like the app.

use std::borrow::Cow;
use std::time::Duration;

use gpui_kit::base::input::CursorBlink;
use gpui_kit::component::{Theme, ThemeRegistry, TitleBar};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Entity, Pixels, Render, Size, Task, Window, WindowBounds,
    WindowOptions,
};

/// The Wayland app id matches the installed desktop file.
const APP_ID: &str = "Turnout";

const THEME_SET: &str = include_str!("../assets/themes/turnout.json");
const LIGHT_THEME: &str = "Turnout Light";
const DARK_THEME: &str = "Turnout Dark";
/// A focused caret stops blinking this long after the last keystroke or click.
/// Every blink redraws the window, and a redraw keeps the GPU driver's working
/// memory (about 170 MiB on Apple Silicon) allocated, so an idle window must
/// stop drawing.
const CURSOR_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const FONTS: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
];

/// The kit root owns the Linux border and resize handles. Its shadow needs
/// a transparent surface outside the frame when the compositor grants CSD.
pub fn open_window<V: Render>(
    title: &'static str,
    size: Size<Pixels>,
    min_size: Size<Pixels>,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        window_min_size: Some(min_size),
        app_id: Some(APP_ID.to_owned()),
        #[cfg(target_os = "linux")]
        window_decorations: Some(gpui_kit::WindowDecorations::Client),
        #[cfg(target_os = "linux")]
        window_background: gpui_kit::WindowBackgroundAppearance::Transparent,
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(title);
        build(window, cx)
    })
}

/// Wayland can grant server decorations and X11 can fall back to them
/// without a compositor. Consult the actual mode on every render.
#[must_use]
pub fn title_bar(window: &Window) -> Option<TitleBar> {
    let server_frame = cfg!(target_os = "linux")
        && matches!(window.window_decorations(), gpui::Decorations::Server);
    (!server_frame).then(TitleBar::new)
}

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
    Theme::update(cx, |theme| theme.cursor_blink = cursor_blink());
    Theme::sync_system_appearance(None, cx);
}

/// The caret: gpui-kit's blink, stopping after [`CURSOR_IDLE_TIMEOUT`].
fn cursor_blink() -> CursorBlink {
    CursorBlink::default().with_idle_timeout(CURSOR_IDLE_TIMEOUT)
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
    fn the_caret_stops_blinking_when_idle() {
        let blink = cursor_blink();
        assert!(!blink.is_steady());
        assert_eq!(blink.idle_timeout(), Some(CURSOR_IDLE_TIMEOUT));
    }

    #[test]
    fn the_theme_set_names_both_themes() {
        assert!(THEME_SET.contains(LIGHT_THEME));
        assert!(THEME_SET.contains(DARK_THEME));
    }
}
