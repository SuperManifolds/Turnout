//! P0b tray spike: a tray-icon 0.25 icon inside `gpui_kit::application().run`,
//! its events sent over a channel into a `cx.spawn` task.
//!
//! `spike-tray` runs interactively: close the window, then use the icon's menu
//! ("Show window", "Quit") or left-click the icon. Every step is logged.
//!
//! `spike-tray --self-test` runs the steps itself. On macOS it opens the real
//! status-item menu from a run loop timer (as a click would) and picks its items
//! through `NSMenu`, so the native menu path, menu tracking and GPUI tasks during
//! tracking are exercised. Elsewhere it sends the commands into the channel
//! directly, which leaves the native menu to the interactive run.

#[cfg(target_os = "macos")]
mod mac;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::{
    App, AppContext, AsyncApp, Bounds, Context, Global, IntoElement, ParentElement, QuitMode,
    Render, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, size,
};
use spike_probe::log;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const SHOW_ID: &str = "show";
const QUIT_ID: &str = "quit";
/// Positions of the menu items, separator included.
const SHOW_INDEX: isize = 0;
const QUIT_INDEX: isize = 2;
const ICON_SIZE: u32 = 32;
const ICON_COLOR: [u8; 3] = [0x2f, 0x80, 0xed];
const WINDOW_WIDTH: f32 = 460.0;
const WINDOW_HEIGHT: f32 = 220.0;
const HEARTBEAT: Duration = Duration::from_millis(50);
const SETTLE: Duration = Duration::from_millis(1500);
const STEP: Duration = Duration::from_millis(500);
const WAIT_LIMIT: Duration = Duration::from_secs(5);
const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(60);

static SELF_TEST: AtomicBool = AtomicBool::new(false);
static SELF_TEST_PASSED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
enum TrayCommand {
    Show,
    Quit,
}

/// Keeps the icon alive: it leaves the tray when dropped.
struct Tray(Rc<TrayIcon>);

impl Global for Tray {}

struct StatusView;

impl Render for StatusView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .gap_2()
            .flex()
            .flex_col()
            .child("Turnout tray spike")
            .child("Close this window: the app keeps running in the tray.")
            .child("Left-click the icon or pick \"Show window\" to reopen it.")
    }
}

fn main() {
    let path = spike_probe::init_log("tray");
    let self_test = std::env::args().any(|a| a == "--self-test");
    log(format!("log file {path}, self-test {self_test}"));
    SELF_TEST.store(self_test, Ordering::SeqCst);
    if self_test {
        start_watchdog();
    }
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            show_window(cx);
            let Some(tray) = start_tray(cx) else {
                log("RESULT: no tray icon on this desktop");
                if self_test {
                    cx.quit();
                }
                return;
            };
            if self_test {
                cx.spawn(async move |cx| self_test_steps(tray, cx).await)
                    .detach();
            }
        });
    // `run` returns here on Linux and Windows. On macOS `quit` terminates the
    // process from inside `run`, so this line never logs there.
    log("run returned");
}

/// Logs the self-test verdict and exits with 1 on failure. Runs on quit,
/// because on macOS `run` never returns.
fn report_self_test() {
    if !SELF_TEST.load(Ordering::SeqCst) {
        return;
    }
    let passed = SELF_TEST_PASSED.load(Ordering::SeqCst);
    log(format!(
        "SELF-TEST {}",
        if passed { "PASS" } else { "FAIL" }
    ));
    if !passed {
        std::process::exit(1);
    }
}

/// Fails the self-test when it has not finished in time, so a hung menu shows.
fn start_watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(SELF_TEST_TIMEOUT);
        log(format!(
            "SELF-TEST FAIL: still running after {SELF_TEST_TIMEOUT:?}"
        ));
        std::process::exit(2);
    });
}

/// Opens the window, or brings the open one to the front.
fn show_window(cx: &mut App) {
    cx.activate(true);
    if let Some(window) = cx.windows().first() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        log("window already open: activated");
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Turnout tray spike".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| StatusView));
    cx.spawn(async move |_| match opening.await {
        Ok(_) => log("window opened"),
        Err(e) => log(format!("open_window failed: {e:#}")),
    })
    .detach();
}

/// Builds the icon and routes its events into a foreground task. `None` when
/// the platform has no tray (for example GNOME without the AppIndicator extension).
fn start_tray(cx: &mut App) -> Option<Rc<TrayIcon>> {
    let icon = match build_icon() {
        Ok(icon) => Rc::new(icon),
        Err(e) => {
            log(format!("tray icon build failed: {e}"));
            return None;
        }
    };
    log(format!("tray icon built, rect {:?}", icon.rect()));
    let (commands, mut received) = spike_probe::channel();
    let menu_commands = commands.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        log(format!(
            "menu event {:?} on {:?}",
            event.id.0,
            std::thread::current().name()
        ));
        match event.id.0.as_str() {
            SHOW_ID => menu_commands.send(TrayCommand::Show),
            QUIT_ID => menu_commands.send(TrayCommand::Quit),
            _ => {}
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            log("icon left-click");
            commands.send(TrayCommand::Show);
        }
    }));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(command) = received.recv().await {
            log(format!("command {command:?} reached the GPUI task"));
            cx.update(|cx| run_command(command, cx));
        }
    })
    .detach();
    cx.set_global(Tray(Rc::clone(&icon)));
    Some(icon)
}

fn build_icon() -> Result<TrayIcon, String> {
    let menu = Menu::with_items(&[
        &MenuItem::with_id(SHOW_ID, "Show window", true, None),
        &PredefinedMenuItem::separator(),
        &MenuItem::with_id(QUIT_ID, "Quit", true, None),
    ])
    .map_err(|e| e.to_string())?;
    let icon = Icon::from_rgba(icon_pixels(), ICON_SIZE, ICON_SIZE).map_err(|e| e.to_string())?;
    TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("Turnout tray spike")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())
}

/// A filled circle, so the icon is visible on light and dark bars.
fn icon_pixels() -> Vec<u8> {
    let center = (ICON_SIZE as f32 - 1.0) / 2.0;
    let radius = ICON_SIZE as f32 / 2.0 - 1.0;
    (0..ICON_SIZE * ICON_SIZE)
        .flat_map(|i| {
            let (x, y) = ((i % ICON_SIZE) as f32, (i / ICON_SIZE) as f32);
            let inside = (x - center).hypot(y - center) <= radius;
            let [r, g, b] = ICON_COLOR;
            [r, g, b, if inside { 255 } else { 0 }]
        })
        .collect()
}

fn run_command(command: TrayCommand, cx: &mut App) {
    match command {
        TrayCommand::Show => show_window(cx),
        TrayCommand::Quit => {
            if let Some(tray) = cx.try_global::<Tray>()
                && let Err(e) = tray.0.set_visible(false)
            {
                log(format!("hiding the icon failed: {e}"));
            }
            cx.remove_global::<Tray>();
            log("tray removed, quitting");
            report_self_test();
            cx.quit();
        }
    }
}

fn window_count(cx: &mut AsyncApp) -> usize {
    cx.update(|cx| cx.windows().len())
}

async fn sleep(cx: &AsyncApp, duration: Duration) {
    cx.background_executor().timer(duration).await;
}

/// Waits until `count` windows are open, up to `WAIT_LIMIT`.
async fn wait_for_windows(cx: &mut AsyncApp, count: usize) -> bool {
    let mut waited = Duration::ZERO;
    while waited < WAIT_LIMIT {
        if window_count(cx) == count {
            return true;
        }
        sleep(cx, STEP).await;
        waited += STEP;
    }
    false
}

fn check(name: &str, ok: bool) -> bool {
    log(format!(
        "CHECK {name}: {}",
        if ok { "ok" } else { "FAILED" }
    ));
    ok
}

async fn self_test_steps(tray: Rc<TrayIcon>, cx: &mut AsyncApp) {
    let ticks = Rc::new(Cell::new(0u64));
    start_heartbeat(Rc::clone(&ticks), cx);
    sleep(cx, SETTLE).await;
    let mut ok = check("window open at start", wait_for_windows(cx, 1).await);
    ok &= check("icon has a rect", tray.rect().is_some());
    log(format!("icon rect {:?}", tray.rect()));

    cx.update(|cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    });
    ok &= check(
        "window closed, app still running",
        wait_for_windows(cx, 0).await,
    );
    let before = ticks.get();
    sleep(cx, STEP).await;
    ok &= check("GPUI tasks run with no window", ticks.get() > before);

    pick(&tray, SHOW_INDEX, TrayCommand::Show, &ticks, cx).await;
    ok &= check(
        "\"Show window\" reopened the window",
        wait_for_windows(cx, 1).await,
    );

    SELF_TEST_PASSED.store(ok, Ordering::SeqCst);
    pick(&tray, QUIT_INDEX, TrayCommand::Quit, &ticks, cx).await;
}

fn start_heartbeat(ticks: Rc<Cell<u64>>, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        loop {
            sleep(cx, HEARTBEAT).await;
            ticks.set(ticks.get() + 1);
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
async fn pick(
    tray: &Rc<TrayIcon>,
    index: isize,
    _: TrayCommand,
    ticks: &Rc<Cell<u64>>,
    cx: &mut AsyncApp,
) {
    mac::pick(tray, index, ticks, cx).await;
}

#[cfg(not(target_os = "macos"))]
async fn pick(
    _: &Rc<TrayIcon>,
    _: isize,
    command: TrayCommand,
    _: &Rc<Cell<u64>>,
    cx: &mut AsyncApp,
) {
    log(format!(
        "no native menu automation on this OS: sending {command:?} into the GPUI task directly"
    ));
    cx.update(|cx| run_command(command, cx));
}
