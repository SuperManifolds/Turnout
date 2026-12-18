//! Offscreen pictures of the app's views, for the examples' `screens` mode:
//! GPUI's headless renderer draws a window that is never shown, so taking
//! them puts nothing on the screen.

use std::path::Path;
use std::sync::Arc;

use gpui::HeadlessAppContext;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Point, Render, Task, Window, WindowBounds,
    WindowOptions, px, size,
};

/// Frames drawn before a picture, so layout and observers settle.
const SETTLE_FRAMES: usize = 4;

/// The two looks every picture is taken in, with the file name suffix.
pub const MODES: [(ThemeMode, &str); 2] = [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")];

/// Draws a `width` by `height` window of `view` offscreen in `mode` and saves
/// it to `path`. `install` sets the app up first (after gpui-kit and the
/// Turnout theme); `show` brings the window to the state to picture.
///
/// # Panics
///
/// When the platform has no offscreen renderer or the picture can't be saved.
pub fn capture<V: Render + 'static>(
    mode: ThemeMode,
    (width, height): (f32, f32),
    path: &Path,
    install: impl FnOnce(&mut App),
    view: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    show: impl FnOnce(&mut HeadlessAppContext, AnyWindowHandle),
) {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::init(cx);
        cx.set_reduce_motion(true);
        install(cx);
        Theme::change(mode, None, cx);
    });
    let opening = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(width), px(height)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| view(window, cx)),
        )
    });
    cx.run_until_parked();
    let (handle, _) = ready(opening).expect("the offscreen window opens");
    settle(&mut cx, handle);
    show(&mut cx, handle);
    settle(&mut cx, handle);
    let image = cx
        .capture_screenshot(handle)
        .expect("offscreen rendering is available");
    image.save(path).expect("the picture is written");
}

/// Draws frames until layout and observers settle.
pub fn settle(cx: &mut HeadlessAppContext, window: AnyWindowHandle) {
    for _ in 0..SETTLE_FRAMES {
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
    }
}

fn ready<T: 'static>(task: Task<T>) -> T {
    use std::future::Future as _;
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(output) => output,
        std::task::Poll::Pending => panic!("the window has not opened"),
    }
}
