//! Turnout's windows. GPUI has no way to hide a window, so closing one really
//! closes it and showing it again opens a new one. The app keeps running with
//! none open (see `lifecycle`).
//!
//! Named `window`, not `windows`, so it never shadows the `windows` crate in
//! `cfg(windows)` code.

pub mod about;
pub mod legacy;
pub mod main;
#[cfg(all(target_os = "macos", not(test)))]
mod metal;
pub mod settings;

use std::time::Duration;

use gpui_kit::component::TitleBar;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AsyncApp, Bounds, Entity, Global, IntoElement, Pixels, Size,
    Task, WindowBounds, WindowOptions,
};

/// The Wayland app id: the basename of the installed `Turnout.desktop`.
const LINUX_APP_ID: &str = "Turnout";
/// How long after a window's last resize step it keeps its extra drawable.
const RESIZE_SETTLE: Duration = Duration::from_millis(500);

/// The windows [`show`] keeps one of each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Main,
    Settings,
    About,
}

/// Where one kind of window is in its life.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Slot {
    #[default]
    Closed,
    /// `open_window` is asynchronous, so a second request while it runs must
    /// not open another window.
    Opening,
    Open(AnyWindowHandle),
}

#[derive(Default)]
struct OpenWindows {
    main: Slot,
    settings: Slot,
    about: Slot,
}

impl Global for OpenWindows {}

impl OpenWindows {
    fn slot_mut(&mut self, kind: Kind) -> &mut Slot {
        match kind {
            Kind::Main => &mut self.main,
            Kind::Settings => &mut self.settings,
            Kind::About => &mut self.about,
        }
    }
}

/// Starts tracking windows. Call before opening any.
pub fn init(cx: &mut App) {
    cx.set_global(OpenWindows::default());
    cx.on_window_closed(|cx, closed| {
        let windows = cx.global_mut::<OpenWindows>();
        for slot in [&mut windows.main, &mut windows.settings, &mut windows.about] {
            if matches!(slot, Slot::Open(handle) if handle.window_id() == closed) {
                *slot = Slot::Closed;
            }
        }
    })
    .detach();
}

/// Where the window of `kind` is.
pub fn slot(kind: Kind, cx: &mut App) -> Slot {
    *cx.default_global::<OpenWindows>().slot_mut(kind)
}

fn set_slot(kind: Kind, slot: Slot, cx: &mut App) {
    *cx.default_global::<OpenWindows>().slot_mut(kind) = slot;
}

/// Brings the window of `kind` to the front, or opens it with `open` when none
/// is open or opening. Safe to call any number of times: tray clicks, a second
/// launch and the Dock can all ask at once. `opened` hears whether the open
/// worked.
fn show<V: 'static>(
    kind: Kind,
    cx: &mut App,
    open: impl FnOnce(&mut App) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>>,
    opened: fn(gpui_kit::Result<()>, &mut App),
) {
    cx.activate(true);
    match slot(kind, cx) {
        Slot::Opening => return,
        Slot::Open(handle) => {
            // GPUI lends the active window to the action until dispatch ends.
            // Only on_window_closed retires a tracked handle.
            cx.defer(move |cx| {
                if let Err(error) = handle.update(cx, |_, window, _| window.activate_window()) {
                    tracing::debug!("couldn't activate {kind:?}: {error}");
                }
            });
            return;
        }
        Slot::Closed => {}
    }
    set_slot(kind, Slot::Opening, cx);
    let opening = open(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = opening.await;
        cx.update(|cx| {
            let outcome = match result {
                Ok((handle, _)) => {
                    set_slot(kind, Slot::Open(handle), cx);
                    limit_drawables();
                    Ok(())
                }
                Err(error) => {
                    set_slot(kind, Slot::Closed, cx);
                    Err(error)
                }
            };
            opened(outcome, cx);
        });
    })
    .detach();
}

/// Caps the GPU memory each open window keeps for drawing (macOS: two
/// drawables per window).
#[cfg(all(target_os = "macos", not(test)))]
fn limit_drawables() {
    let capped = metal::set_drawables(metal::MAX_DRAWABLES);
    tracing::debug!("{capped} window layers hold at most two drawables");
}

#[cfg(not(all(target_os = "macos", not(test))))]
fn limit_drawables() {}

/// Gives the windows a drawable more while one is being resized, and takes it
/// back once `settled` resolves (macOS). Returns the task to keep alive until
/// then; a new resize replaces it, so the count drops once resizing stops.
pub fn resizing(cx: &mut App) -> Task<()> {
    #[cfg(all(target_os = "macos", not(test)))]
    metal::set_drawables(metal::RESIZE_DRAWABLES);
    let settled = cx.background_executor().timer(RESIZE_SETTLE);
    cx.spawn(async move |_| {
        settled.await;
        limit_drawables();
    })
}

/// Window options shared by Turnout's windows: gpui-kit's `TitleBar` draws
/// the title bar everywhere, and Linux gets client-side decorations.
fn options(size: Size<Pixels>, min_size: Size<Pixels>, cx: &App) -> WindowOptions {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        window_min_size: Some(min_size),
        app_id: Some(LINUX_APP_ID.to_owned()),
        ..TitleBar::window_options()
    };
    linux_options(options)
}

#[cfg(target_os = "linux")]
fn linux_options(options: WindowOptions) -> WindowOptions {
    WindowOptions {
        window_decorations: Some(gpui_kit::WindowDecorations::Client),
        window_background: gpui_kit::WindowBackgroundAppearance::Opaque,
        ..options
    }
}

#[cfg(not(target_os = "linux"))]
fn linux_options(options: WindowOptions) -> WindowOptions {
    options
}

/// Wraps a window's content in the Linux client-side frame: border, shadow
/// and resize areas.
#[cfg(target_os = "linux")]
fn frame(content: impl IntoElement) -> AnyElement {
    use gpui_kit::ParentElement as _;
    gpui_kit::component::window_border()
        .child(content)
        .into_any_element()
}

#[cfg(not(target_os = "linux"))]
fn frame(content: impl IntoElement) -> AnyElement {
    content.into_any_element()
}
