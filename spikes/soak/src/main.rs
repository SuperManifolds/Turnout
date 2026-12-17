//! P0b image soak: a GPUI window paints a grid of 512 px `RenderImage` tiles
//! with `paint_image` every frame, sliding through a pool of distinct images so
//! the atlas keeps evicting and uploading tiles, as a panned map does. It logs
//! the process memory every `REPORT_EVERY` and at each minute, then quits.
//!
//! On Windows this measures gpui#110 (private bytes growth from D3D11
//! `UpdateSubresource` atlas uploads). Settings, all optional:
//! `SOAK_MINUTES` (30), `SOAK_IMAGES` (400), `SOAK_STEP` (tiles the grid slides
//! per frame, 1), `SPIKE_LOG_DIR` (where the log goes, the working directory).

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext, AsyncApp, Bounds, Context, Corners, Entity, Image, ImageFormat, IntoElement,
    ParentElement, QuitMode, Render, RenderImage, Styled, TitlebarOptions, Window, WindowBounds,
    WindowOptions, canvas, div, point, px, size,
};
use spike_probe::{log, memory, memory_text};

const TILE_PIXELS: u32 = 512;
const COLUMNS: usize = 6;
const ROWS: usize = 3;
const TILE_LOGICAL: f32 = 200.0;
const DEFAULT_MINUTES: u64 = 30;
const DEFAULT_IMAGES: usize = 400;
const DEFAULT_STEP: usize = 1;
const REPORT_EVERY: Duration = Duration::from_secs(10);
const MINUTE: Duration = Duration::from_secs(60);

struct Settings {
    minutes: u64,
    images: usize,
    step: usize,
}

impl Settings {
    fn from_env() -> Self {
        let read = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        Self {
            minutes: read("SOAK_MINUTES", DEFAULT_MINUTES),
            images: read("SOAK_IMAGES", DEFAULT_IMAGES as u64) as usize,
            step: read("SOAK_STEP", DEFAULT_STEP as u64) as usize,
        }
    }
}

struct Soak {
    images: Vec<Arc<RenderImage>>,
    offset: usize,
    step: usize,
    frames: u64,
}

impl Render for Soak {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        self.frames += 1;
        self.offset = (self.offset + self.step) % self.images.len();
        let tiles: Vec<Arc<RenderImage>> = (0..COLUMNS * ROWS)
            .map(|i| Arc::clone(&self.images[(self.offset + i) % self.images.len()]))
            .collect();
        div().size_full().child(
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
        if let Err(e) = window.paint_image(cell, cell, Corners::default(), tile, 0, false) {
            log(format!("paint_image failed: {e:#}"));
        }
    }
}

/// A distinct 512 px tile: a colour per index, with stripes whose period and
/// angle also follow the index, as a portable anymap (PAM) image.
fn tile_pam(index: usize) -> Vec<u8> {
    let header = format!(
        "P7\nWIDTH {TILE_PIXELS}\nHEIGHT {TILE_PIXELS}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
    );
    let mut bytes = header.into_bytes();
    let hue = (index * 37 % 360) as u32;
    let period = 8 + (index % 24) as u32;
    let base = [
        (hue * 255 / 360) as u8,
        (255 - hue * 200 / 360) as u8,
        (index * 13 % 256) as u8,
    ];
    for y in 0..TILE_PIXELS {
        for x in 0..TILE_PIXELS {
            let stripe = ((x + y * (1 + (index as u32 % 3))) / period).is_multiple_of(2);
            let shade = if stripe { 255 } else { 128 };
            bytes.extend(base.iter().map(|c| (u32::from(*c) * shade / 255) as u8));
            bytes.push(255);
        }
    }
    bytes
}

fn build_images(count: usize, cx: &App) -> Vec<Arc<RenderImage>> {
    let started = Instant::now();
    let images: Vec<Arc<RenderImage>> = (0..count)
        .filter_map(|i| {
            Image::from_bytes(ImageFormat::Pnm, tile_pam(i))
                .to_image_data(cx.svg_renderer())
                .map_err(|e| log(format!("tile {i} failed to decode: {e:#}")))
                .ok()
        })
        .collect();
    log(format!(
        "built {} distinct {TILE_PIXELS} px images in {:.1}s ({:.0} MiB of pixels), {}",
        images.len(),
        started.elapsed().as_secs_f64(),
        (images.len() as f64) * f64::from(TILE_PIXELS * TILE_PIXELS * 4) / 1_048_576.0,
        memory_text()
    ));
    images
}

fn main() {
    let path = spike_probe::init_log("soak");
    let settings = Settings::from_env();
    log(format!(
        "log file {path}; {} min, {} images, step {}, {} tiles painted per frame; {}",
        settings.minutes,
        settings.images,
        settings.step,
        COLUMNS * ROWS,
        memory_text()
    ));
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            let images = build_images(settings.images, cx);
            if images.is_empty() {
                log("no images, quitting");
                cx.quit();
                return;
            }
            open(images, settings, cx);
        });
    // `run` returns here on Linux and Windows; on macOS `quit` exits inside it.
    log("run returned");
}

fn open(images: Vec<Arc<RenderImage>>, settings: Settings, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(
                px(TILE_LOGICAL * COLUMNS as f32),
                px(TILE_LOGICAL * ROWS as f32),
            ),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Turnout image soak".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let step = settings.step;
    let opening = gpui_kit::open_window(options, cx, move |_, cx| {
        cx.new(|_| Soak {
            images,
            offset: 0,
            step,
            frames: 0,
        })
    });
    cx.spawn(async move |cx| match opening.await {
        Ok((_, view)) => report(view, settings.minutes, cx).await,
        Err(e) => {
            log(format!("open_window failed: {e:#}"));
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Logs memory and frame rate every `REPORT_EVERY`, marks each minute, and
/// quits after `minutes` with a one-line JSON summary.
async fn report(view: Entity<Soak>, minutes: u64, cx: &mut AsyncApp) {
    let started = Instant::now();
    let end = MINUTE * minutes as u32;
    let mut marks: Vec<(u64, u64)> = Vec::new();
    let mut last_frames = 0u64;
    let mut next_minute = 1u64;
    while started.elapsed() < end {
        cx.background_executor().timer(REPORT_EVERY).await;
        let frames = cx.update(|cx| view.read(cx).frames);
        let fps = (frames - last_frames) as f64 / REPORT_EVERY.as_secs_f64();
        last_frames = frames;
        log(format!(
            "t={:.0}s frames={frames} fps={fps:.1} {}",
            started.elapsed().as_secs_f64(),
            memory_text()
        ));
        if started.elapsed() >= MINUTE * next_minute as u32 {
            let bytes = memory().map_or(0, |(_, b)| b);
            log(format!("MINUTE {next_minute}: {}", memory_text()));
            marks.push((next_minute, bytes));
            next_minute += 1;
        }
    }
    let metric = memory().map_or("none", |(name, _)| name);
    let marks: Vec<String> = marks
        .iter()
        .map(|(minute, bytes)| format!("\"{minute}\":{bytes}"))
        .collect();
    log(format!(
        "SUMMARY {{\"os\":\"{}\",\"metric\":\"{metric}\",\"minutes\":{minutes},\"frames\":{last_frames},\"bytes_at_minute\":{{{}}}}}",
        std::env::consts::OS,
        marks.join(",")
    ));
    cx.update(|cx| cx.quit());
}
