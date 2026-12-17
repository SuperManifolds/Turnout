//! P0b mbgl + GPUI spike (assumption A6): a GPUI window stays open and keeps
//! drawing while the same process renders ORM tiles with `maplibre_native` on
//! worker threads, one renderer each, as the app's ORM workers do. Each
//! rendered tile is shown in the window through `paint_image`.
//!
//! It exits 0 after `TILE_COUNT` tiles with the window still drawing, 1 when a
//! render fails, and 3 when no tile or frame arrives for `HANG_AFTER` (a hang).
//! Settings: `MBGL_WORKERS` (2), `SPIKE_LOG_DIR`, and `MBGL_NO_WINDOW=1`, a
//! control run with the same renderers and no window.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext, AsyncApp, Bounds, Context, Corners, Entity, Image, ImageFormat, IntoElement,
    ParentElement, QuitMode, Render, RenderImage, Styled, TitlebarOptions, Window, WindowBounds,
    WindowOptions, canvas, div, point, px, size,
};
use maplibre_native::{ImageRenderer, ImageRendererBuilder, ResourceOptions, Tile};
use spike_probe::{log, memory_text};

const STYLE: &str = include_str!("../../../src-tauri/resources/orm/orm.json");
/// The host `build_orm_style.py` bakes into `STYLE`.
const STYLE_SOURCE_BASE: &str = "https://openrailwaymap.app";
/// The ORM host the app renders from by default.
const ORM_BASE: &str = "https://orm.sorlie.io";
const GLYPHS_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../src-tauri/resources/orm/glyphs"
);
const TILE_PIXELS: u32 = 512;
const CACHE_BYTES: u64 = 512 * 1024 * 1024;
/// A 10 x 10 block of z14 tiles over Dortmund Hbf (the bench's first point).
const ZOOM: u8 = 14;
const CENTER: (f64, f64) = (51.512, 7.463);
const GRID: u32 = 10;
const TILE_COUNT: usize = (GRID * GRID) as usize;
const DEFAULT_WORKERS: usize = 2;
const COLUMNS: usize = 5;
const ROWS: usize = 2;
const TILE_LOGICAL: f32 = 200.0;
const HANG_AFTER: Duration = Duration::from_secs(120);
const WATCH_EVERY: Duration = Duration::from_secs(5);

/// Frames the window drew, read by the hang watchdog.
static FRAMES: AtomicU64 = AtomicU64::new(0);
/// Tile results that reached the GPUI task.
static RESULTS: AtomicU64 = AtomicU64::new(0);
/// Whether a window draws, so the watchdog expects frames.
static WINDOWED: AtomicBool = AtomicBool::new(true);

struct Rendered {
    tile: (u8, u32, u32),
    worker: usize,
    millis: u128,
    pixels: Result<(u32, u32, Vec<u8>), String>,
}

struct Shown {
    recent: Vec<Arc<RenderImage>>,
    ok: usize,
    failed: usize,
}

impl Render for Shown {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        FRAMES.fetch_add(1, Ordering::Relaxed);
        let tiles = self.recent.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(format!(
                "tiles rendered {} / {TILE_COUNT}, failed {}",
                self.ok, self.failed
            ))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint_tiles(bounds, tiles, window),
                )
                .size_full(),
            )
    }
}

fn paint_tiles(
    bounds: Bounds<gpui_kit::Pixels>,
    tiles: Vec<Arc<RenderImage>>,
    window: &mut Window,
) {
    for (i, tile) in tiles.into_iter().enumerate() {
        let (column, row) = ((i % COLUMNS) as f32, (i / COLUMNS) as f32);
        let cell = Bounds::new(
            point(
                bounds.origin.x + px(column * TILE_LOGICAL),
                bounds.origin.y + px(row * TILE_LOGICAL),
            ),
            size(px(TILE_LOGICAL), px(TILE_LOGICAL)),
        );
        let _ = window.paint_image(cell, cell, Corners::default(), tile, 0, false);
    }
}

fn tile_xy(lat: f64, lon: f64, z: u8) -> (u32, u32) {
    let n = f64::from(1u32 << z);
    let x = (lon + 180.0) / 360.0 * n;
    let lat_rad = lat.to_radians();
    let y = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (x.floor() as u32, y.floor() as u32)
}

fn tiles() -> Vec<(u8, u32, u32)> {
    let (cx, cy) = tile_xy(CENTER.0, CENTER.1, ZOOM);
    let (x0, y0) = (cx - GRID / 2, cy - GRID / 2);
    (0..GRID * GRID)
        .map(|i| (ZOOM, x0 + i % GRID, y0 + i / GRID))
        .collect()
}

/// `STYLE` as the app loads it by default: specialized to the default options,
/// glyphs from the bundled directory, tiles and sprites from `ORM_BASE`.
fn runtime_style() -> String {
    let defaults = turnout_core::orm_style::default_state(STYLE).expect("valid style json");
    turnout_core::orm_style::specialize(STYLE, &defaults)
        .replace(
            &format!("{STYLE_SOURCE_BASE}/font/"),
            &format!("file://{GLYPHS_DIR}/"),
        )
        .replace(STYLE_SOURCE_BASE, ORM_BASE)
}

/// `MBGL_CACHE_MIB` overrides the bench's 512 MiB resource cache limit.
fn cache_bytes() -> u64 {
    std::env::var("MBGL_CACHE_MIB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(CACHE_BYTES, |mib| mib * 1024 * 1024)
}

fn tile_renderer(worker: usize) -> ImageRenderer<Tile> {
    let size = NonZeroU32::new(TILE_PIXELS).expect("nonzero tile size");
    let opts = ResourceOptions::default()
        .with_cache_path(std::env::temp_dir().join(format!("spike-mbgl-cache-{worker}.db")))
        .with_maximum_cache_size(cache_bytes());
    let mut renderer = ImageRendererBuilder::new()
        .with_size(size, size)
        .with_pixel_ratio(1.0_f32)
        .with_resource_options(opts)
        .build_tile_renderer()
        .expect("failed to build tile renderer (no working GPU backend)");
    renderer.load_style_from_json_str(runtime_style());
    renderer
}

/// Starts `workers` threads, each with its own renderer, splitting `tiles`.
fn start_workers(workers: usize, sender: &spike_probe::Sender<Rendered>) {
    let all = tiles();
    for worker in 0..workers {
        let mine: Vec<_> = all.iter().copied().skip(worker).step_by(workers).collect();
        let sender = sender.clone();
        std::thread::Builder::new()
            .name(format!("orm-render-{worker}"))
            .spawn(move || render_all(worker, &mine, &sender))
            .expect("spawn render worker");
    }
}

fn render_all(worker: usize, tiles: &[(u8, u32, u32)], sender: &spike_probe::Sender<Rendered>) {
    let started = Instant::now();
    let mut renderer = tile_renderer(worker);
    log(format!(
        "worker {worker}: renderer ready in {:.1}s, {}",
        started.elapsed().as_secs_f64(),
        memory_text()
    ));
    for (i, &(z, x, y)) in tiles.iter().enumerate() {
        let started = Instant::now();
        let pixels = renderer
            .render_tile(z, x, y)
            .map(|image| {
                let image = image.as_image();
                (image.width(), image.height(), image.as_raw().clone())
            })
            .map_err(|e| format!("{e:?}"));
        if i == 0 {
            log(format!(
                "worker {worker}: first tile rendered, {}",
                memory_text()
            ));
        }
        sender.send(Rendered {
            tile: (z, x, y),
            worker,
            millis: started.elapsed().as_millis(),
            pixels,
        });
    }
}

fn to_render_image(width: u32, height: u32, rgba: &[u8], cx: &App) -> Option<Arc<RenderImage>> {
    let header = format!(
        "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
    );
    let mut bytes = header.into_bytes();
    bytes.extend_from_slice(rgba);
    Image::from_bytes(ImageFormat::Pnm, bytes)
        .to_image_data(cx.svg_renderer())
        .map_err(|e| log(format!("tile decode failed: {e:#}")))
        .ok()
}

/// Exits with 3 when neither a tile result nor a frame arrives for `HANG_AFTER`.
fn start_hang_watchdog() {
    std::thread::spawn(|| {
        let mut last = (0, 0);
        let mut quiet = Duration::ZERO;
        loop {
            std::thread::sleep(WATCH_EVERY);
            let now = (
                RESULTS.load(Ordering::Relaxed),
                FRAMES.load(Ordering::Relaxed),
            );
            let frames_stuck = WINDOWED.load(Ordering::Relaxed) && now.1 == last.1;
            quiet = if now.0 == last.0 || frames_stuck {
                quiet + WATCH_EVERY
            } else {
                Duration::ZERO
            };
            last = now;
            if quiet >= HANG_AFTER {
                log(format!(
                    "HANG: results {} frames {} unchanged for {HANG_AFTER:?}; {}",
                    now.0,
                    now.1,
                    memory_text()
                ));
                std::process::exit(3);
            }
        }
    });
}

fn main() {
    let path = spike_probe::init_log("mbgl");
    let workers = std::env::var("MBGL_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_WORKERS);
    log(format!(
        "log file {path}; {TILE_COUNT} tiles on {workers} workers; {}",
        memory_text()
    ));
    start_hang_watchdog();
    let failed = Arc::new(AtomicU64::new(0));
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            open(workers, failed, cx);
        });
    // `run` returns here on Linux and Windows. On macOS `quit` terminates the
    // process from inside `run`, so the verdict is logged before quitting.
    log("run returned");
}

/// Logs the verdict, and exits with 1 on a failure.
fn report(failed: u64) {
    log(format!(
        "SPIKE {}",
        if failed == 0 { "PASS" } else { "FAIL" }
    ));
    if failed > 0 {
        std::process::exit(1);
    }
}

fn open(workers: usize, failed: Arc<AtomicU64>, cx: &mut App) {
    if std::env::var("MBGL_NO_WINDOW").is_ok_and(|v| v == "1") {
        WINDOWED.store(false, Ordering::Relaxed);
        log("control run: no window");
        let view = cx.new(|_| Shown {
            recent: Vec::new(),
            ok: 0,
            failed: 0,
        });
        cx.spawn(async move |cx| collect(view, workers, failed, cx).await)
            .detach();
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(
                px(TILE_LOGICAL * COLUMNS as f32),
                px(TILE_LOGICAL * ROWS as f32 + 30.0),
            ),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Turnout mbgl + GPUI spike".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(|_| Shown {
            recent: Vec::new(),
            ok: 0,
            failed: 0,
        })
    });
    cx.spawn(async move |cx| match opening.await {
        Ok((_, view)) => {
            log("window open; starting renderers");
            collect(view, workers, failed, cx).await;
        }
        Err(e) => {
            log(format!("open_window failed: {e:#}"));
            report(1);
        }
    })
    .detach();
}

async fn collect(view: Entity<Shown>, workers: usize, failed: Arc<AtomicU64>, cx: &mut AsyncApp) {
    let started = Instant::now();
    let (sender, mut received) = spike_probe::channel();
    start_workers(workers, &sender);
    drop(sender);
    let frames_at_start = FRAMES.load(Ordering::Relaxed);
    let mut slowest = 0u128;
    while let Some(rendered) = received.recv().await {
        RESULTS.fetch_add(1, Ordering::Relaxed);
        slowest = slowest.max(rendered.millis);
        let image = match &rendered.pixels {
            Ok((w, h, rgba)) => cx.update(|cx| to_render_image(*w, *h, rgba, cx)),
            Err(e) => {
                log(format!(
                    "tile {:?} on worker {} failed: {e}",
                    rendered.tile, rendered.worker
                ));
                None
            }
        };
        if image.is_none() {
            failed.fetch_add(1, Ordering::SeqCst);
        }
        cx.update(|cx| {
            view.update(cx, |shown, cx| {
                match image {
                    Some(image) => {
                        shown.ok += 1;
                        shown.recent.insert(0, image);
                        shown.recent.truncate(COLUMNS * ROWS);
                    }
                    None => shown.failed += 1,
                }
                cx.notify();
            });
        });
        let done = RESULTS.load(Ordering::Relaxed);
        if done.is_multiple_of(10) {
            log(format!(
                "{done}/{TILE_COUNT} tiles, frames {}, {}",
                FRAMES.load(Ordering::Relaxed),
                memory_text()
            ));
        }
    }
    let frames = FRAMES.load(Ordering::Relaxed) - frames_at_start;
    log(format!(
        "SUMMARY {{\"os\":\"{}\",\"workers\":{workers},\"tiles\":{},\"failed\":{},\"seconds\":{:.1},\"slowest_ms\":{slowest},\"frames_during\":{frames},\"memory\":\"{}\"}}",
        std::env::consts::OS,
        RESULTS.load(Ordering::Relaxed),
        failed.load(Ordering::SeqCst),
        started.elapsed().as_secs_f64(),
        memory_text()
    ));
    if frames == 0 && WINDOWED.load(Ordering::Relaxed) {
        log("the window drew no frame while tiles rendered");
        failed.fetch_add(1, Ordering::SeqCst);
    }
    report(failed.load(Ordering::SeqCst));
    cx.update(|cx| cx.quit());
}
