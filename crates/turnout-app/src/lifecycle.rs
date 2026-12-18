//! Quitting. Turnout keeps running with no window open, because NIMBY Rails
//! reads its tile servers, so it only quits when the user asks: the tray's
//! Quit item, the app menu or the Dock.

use gpui_kit::{App, Global, QuitMode};

use crate::backend::{self, CrashReporting};

/// Closing the last window never quits.
pub const QUIT_MODE: QuitMode = QuitMode::Explicit;

#[derive(Default)]
struct Lifecycle {
    quitting: bool,
    confirm_on_open: bool,
    crash_reporting: Option<CrashReporting>,
}

impl Global for Lifecycle {}

/// Sets the quit mode and the quit handler. The handler stops the servers and
/// flushes crash reports, because on macOS `cx.quit()` ends the process from
/// inside `Application::run` and nothing after `run` executes. GPUI gives quit
/// handlers 200 ms. Only pending edits need flushing here.
pub fn init(crash_reporting: Option<CrashReporting>, cx: &mut App) {
    cx.set_quit_mode(QUIT_MODE);
    cx.set_global(Lifecycle {
        quitting: false,
        confirm_on_open: false,
        crash_reporting,
    });
    cx.on_app_quit(|cx| {
        backend::stop(cx);
        // Dropping the guard flushes the crash reports.
        cx.global_mut::<Lifecycle>().crash_reporting = None;
        async {}
    })
    .detach();
}

/// Whether [`quit`] has started.
pub fn is_quitting(cx: &App) -> bool {
    cx.try_global::<Lifecycle>()
        .is_some_and(|lifecycle| lifecycle.quitting)
}

/// Quits Turnout when the user asks (the tray's Quit item, the app menu):
/// in the main window, it first asks whether to quit while NIMBY Rails is
/// using Turnout's tiles.
pub fn request_quit(cx: &mut App) {
    cx.defer(confirm_quit);
}

/// A tray quit may need a window to present the confirmation.
pub fn main_opened(success: bool, cx: &mut App) {
    if std::mem::take(&mut cx.global_mut::<Lifecycle>().confirm_on_open) && success {
        request_quit(cx);
    }
}

fn confirm_quit(cx: &mut App) {
    let Some(main) = crate::window::main::open_handle(cx) else {
        if crate::ui::notices::active_game(cx) {
            cx.global_mut::<Lifecycle>().confirm_on_open = true;
            crate::window::main::show(cx);
        } else {
            quit(cx);
        }
        return;
    };
    let answer = main.update(cx, |_, window, cx| {
        crate::ui::notices::confirm_quit(window, cx)
    });
    let Ok(answer) = answer else {
        tracing::warn!("could not ask the main window to confirm quit");
        return;
    };
    cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
        if answer.await {
            cx.update(quit);
        }
    })
    .detach();
}

/// Quits Turnout: removes the tray icon, stops the servers, then quits GPUI.
pub fn quit(cx: &mut App) {
    if is_quitting(cx) {
        return;
    }
    cx.global_mut::<Lifecycle>().quitting = true;
    crate::tray::remove(cx);
    backend::stop(cx);
    cx.quit();
}
