//! P0b `open_window` failure spike: forces `open_window` to fail and checks
//! that the app keeps running with no window (timers, a background thread
//! serving TCP, as the tile servers do), then that a later normal window opens.
//!
//! `spike-openfail [popup|zero-size|huge]` picks how to fail:
//! - `popup` (default): an anchored popup whose parent window does not exist.
//!   macOS, Windows and X11 reject popups, Wayland rejects the missing parent.
//! - `zero-size`: a 0x0 window, the "invalid size" idea for Linux.
//! - `huge`: a 100000x100000 window.
//! - `normal`: a plain window, for failures forced from outside, such as no
//!   GPU on Linux (`VK_ICD_FILENAMES=/nonexistent
//!   __EGL_VENDOR_LIBRARY_FILENAMES=/nonexistent spike-openfail normal`).
//!
//! `zero-size` and `huge` may well open on some platforms: the log says which.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use gpui_kit::popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity, PopupOptions};
use gpui_kit::{
    AppContext, AsyncApp, Bounds, Context, IntoElement, ParentElement, QuitMode, Render, Styled,
    Window, WindowBounds, WindowHandle, WindowId, WindowKind, WindowOptions, div, point, px, size,
};
use spike_probe::log;

const HEADLESS_FOR: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(100);
const MIN_TICKS: u64 = 20;
const NORMAL_WIDTH: f32 = 400.0;
const NORMAL_HEIGHT: f32 = 200.0;
const HUGE: f32 = 100_000.0;
/// A window id no window has: the slot map never reaches it.
const MISSING_WINDOW: u64 = u64::MAX >> 1;
const PING: &[u8] = b"ping";

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .child("open_window spike: a normal window after the failure")
    }
}

fn main() {
    let path = spike_probe::init_log("openfail");
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "popup".to_owned());
    log(format!("log file {path}, mode {mode}"));
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            let Some(options) = failing_options(&mode) else {
                log(format!("unknown mode {mode}"));
                cx.quit();
                return;
            };
            let opening = cx.open_window(options, |_, cx| cx.new(|_| Blank));
            cx.spawn(async move |cx| {
                let failed = match opening.await {
                    Ok(_) => {
                        log(format!(
                            "RESULT {mode}: open_window succeeded, no error to handle"
                        ));
                        false
                    }
                    Err(e) => {
                        log(format!("RESULT {mode}: open_window returned Err: {e:#}"));
                        true
                    }
                };
                let headless = run_headless(cx).await;
                let recovered = open_normal_window(cx).await;
                report(failed && headless && recovered);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    // `run` returns here on Linux and Windows. On macOS `quit` terminates the
    // process from inside `run`, so the verdict is logged before quitting.
    log("run returned");
}

/// Logs the verdict, and exits with 1 on a failure.
fn report(passed: bool) {
    log(format!("SPIKE {}", if passed { "PASS" } else { "FAIL" }));
    if !passed {
        std::process::exit(1);
    }
}

fn failing_options(mode: &str) -> Option<WindowOptions> {
    let bounds = |w: f32, h: f32| {
        Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(w), px(h)),
        )))
    };
    let options = match mode {
        "popup" => {
            let parent = WindowHandle::<Blank>::new(WindowId::from(MISSING_WINDOW)).into();
            WindowOptions {
                window_bounds: bounds(NORMAL_WIDTH, NORMAL_HEIGHT),
                kind: WindowKind::AnchoredPopup(PopupOptions {
                    parent,
                    anchor_rect: Bounds::new(point(px(0.0), px(0.0)), size(px(10.0), px(10.0))),
                    anchor: PopupAnchor::BottomLeft,
                    gravity: PopupGravity::BottomRight,
                    constraint_adjustment: PopupConstraintAdjustment::empty(),
                    offset: point(px(0.0), px(0.0)),
                    grab: false,
                }),
                ..Default::default()
            }
        }
        "zero-size" => WindowOptions {
            window_bounds: bounds(0.0, 0.0),
            ..Default::default()
        },
        "huge" => WindowOptions {
            window_bounds: bounds(HUGE, HUGE),
            ..Default::default()
        },
        "normal" => WindowOptions {
            window_bounds: bounds(NORMAL_WIDTH, NORMAL_HEIGHT),
            ..Default::default()
        },
        _ => return None,
    };
    Some(options)
}

/// With no window open: foreground timers keep ticking and a background
/// thread keeps answering TCP, for `HEADLESS_FOR`.
async fn run_headless(cx: &mut AsyncApp) -> bool {
    let windows = cx.update(|cx| cx.windows().len());
    log(format!("windows open after the failure: {windows}"));
    let echo = match start_echo_server() {
        Ok(port) => port,
        Err(e) => {
            log(format!("echo server failed to start: {e}"));
            return false;
        }
    };
    let mut ticks = 0u64;
    let mut answered = 0u64;
    let mut waited = Duration::ZERO;
    while waited < HEADLESS_FOR {
        cx.background_executor().timer(TICK).await;
        waited += TICK;
        ticks += 1;
        let ping = cx.background_executor().spawn(async move { ping(echo) });
        if ping.await {
            answered += 1;
        }
    }
    log(format!(
        "headless for {HEADLESS_FOR:?}: {ticks} timer ticks, {answered} TCP round trips"
    ));
    ticks >= MIN_TICKS && answered == ticks
}

fn start_echo_server() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4];
            if stream.read_exact(&mut buf).is_ok() {
                let _ = stream.write_all(&buf);
            }
        }
    });
    Ok(port)
}

fn ping(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let mut buf = [0u8; 4];
    stream.write_all(PING).is_ok() && stream.read_exact(&mut buf).is_ok() && buf == PING
}

/// Opens a normal window after the failure, as "show window" would.
async fn open_normal_window(cx: &mut AsyncApp) -> bool {
    let opening = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(NORMAL_WIDTH), px(NORMAL_HEIGHT)),
                cx,
            ))),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Blank))
    });
    match opening.await {
        Ok(_) => {
            log("a normal window opened after the failure");
            true
        }
        Err(e) => {
            log(format!("the normal window failed too: {e:#}"));
            false
        }
    }
}
