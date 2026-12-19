//! The tray icon (menu bar item on macOS): "Show Turnout" and "Quit Turnout".
//!
//! tray-icon runs next to GPUI's event loop. Its handlers run on whatever thread
//! the platform delivers on and only send into a channel; a GPUI task applies
//! each command. Never call `TrayIcon::show_menu`: it keeps the icon's
//! `RefCell` borrowed through the menu's nested loop, and a GPUI task touching
//! the icon meanwhile panics. The platform opens the menu by itself.

use gpui_kit::{App, AsyncApp, Global};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::channel::channel;

const TOOLTIP: &str = "Turnout is serving maps to NIMBY Rails";
const SHOW_LABEL: &str = "Show Turnout";
/// Replaces [`SHOW_LABEL`] after the main window failed to open.
pub const RETRY_LABEL: &str = "Try opening the window again";
const QUIT_LABEL: &str = "Quit Turnout";
const SHOW_ID: &str = "show";
const QUIT_ID: &str = "quit";
const ICON_SIZE: u32 = 32;
/// The app icon as raw 32x32 RGBA, decoded from `icons/32x32.png`.
const ICON_RGBA: &[u8] = include_bytes!("../assets/tray/icon-32.rgba");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayCommand {
    Show,
    Quit,
}

/// The live icon. It leaves the tray when dropped.
struct Tray {
    icon: TrayIcon,
    show_item: MenuItem,
}

impl Global for Tray {}

/// What the menu shows, kept apart from the icon so it also exists where no
/// tray does.
#[derive(Default)]
struct TrayState {
    window_failed: bool,
}

impl Global for TrayState {}

/// Puts the icon in the tray. Returns false where the desktop has no tray (for
/// example GNOME without the `AppIndicator` extension); Turnout keeps running
/// and a second launch or the Dock opens the window.
pub fn start(cx: &mut App) -> bool {
    let show_item = MenuItem::with_id(SHOW_ID, show_label(cx), true, None);
    let icon = match build_icon(&show_item) {
        Ok(icon) => icon,
        Err(error) => {
            tracing::warn!("no tray icon: {error}");
            return false;
        }
    };
    listen(cx);
    cx.set_global(Tray { icon, show_item });
    true
}

/// Shows the status line as the tooltip.
pub fn set_status(status: &str, cx: &App) {
    let Some(tray) = cx.try_global::<Tray>() else {
        return;
    };
    let tooltip = format!("{TOOLTIP}\n{status}");
    if let Err(error) = tray.icon.set_tooltip(Some(tooltip)) {
        tracing::warn!("tray tooltip: {error}");
    }
}

/// Records whether the main window failed to open, which turns "Show Turnout"
/// into "Try opening the window again".
pub fn set_window_failed(failed: bool, cx: &mut App) {
    cx.default_global::<TrayState>().window_failed = failed;
    let label = show_label(cx);
    if let Some(tray) = cx.try_global::<Tray>() {
        tray.show_item.set_text(label);
    }
}

/// The label of the menu's first item.
pub fn show_label(cx: &App) -> &'static str {
    let failed = cx
        .try_global::<TrayState>()
        .is_some_and(|state| state.window_failed);
    if failed { RETRY_LABEL } else { SHOW_LABEL }
}

/// Takes the icon out of the tray.
pub fn remove(cx: &mut App) {
    let Some(tray) = cx.try_global::<Tray>() else {
        return;
    };
    if let Err(error) = tray.icon.set_visible(false) {
        tracing::warn!("hiding the tray icon: {error}");
    }
    cx.remove_global::<Tray>();
}

fn build_icon(show_item: &MenuItem) -> Result<TrayIcon, String> {
    let menu = Menu::with_items(&[
        show_item,
        &PredefinedMenuItem::separator(),
        &MenuItem::with_id(QUIT_ID, QUIT_LABEL, true, None),
    ])
    .map_err(|error| error.to_string())?;
    let icon = Icon::from_rgba(ICON_RGBA.to_vec(), ICON_SIZE, ICON_SIZE)
        .map_err(|error| error.to_string())?;
    let builder = TrayIconBuilder::new().with_id(crate::APP_ID);
    #[cfg(target_os = "linux")]
    let builder = builder.with_title(crate::APP_NAME);
    builder
        .with_icon(icon)
        .with_tooltip(TOOLTIP)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|error| error.to_string())
}

/// Routes menu picks and left clicks into a GPUI task.
fn listen(cx: &mut App) {
    let (commands, mut received) = channel();
    let menu_commands = commands.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id.0.as_str() {
        SHOW_ID => menu_commands.send(TrayCommand::Show),
        QUIT_ID => menu_commands.send(TrayCommand::Quit),
        _ => {}
    }));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            commands.send(TrayCommand::Show);
        }
    }));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(command) = received.recv().await {
            cx.update(|cx| run(command, cx));
        }
    })
    .detach();
}

fn run(command: TrayCommand, cx: &mut App) {
    match command {
        TrayCommand::Show => crate::window::main::show(cx),
        TrayCommand::Quit => crate::lifecycle::request_quit(cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_square_rgba() {
        assert_eq!(ICON_RGBA.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
    }
}
