//! The map on its own in a window, for running, screenshots and memory checks.
//!
//! By default every layer comes from fixture tiles in memory: a base map, the
//! rail overlay and one map source, at their real tile sizes. Settings, all
//! optional:
//! - `TURNOUT_MAP_LIVE=1`: fetch over HTTP instead, the rail overlay from a
//!   running Turnout on 127.0.0.1:17854 and the base map from CARTO (with the
//!   compiled-in `CARTO_API_KEY`, else `OpenFreeMap` from the same Turnout).
//! - `TURNOUT_MAP_PAN_SECS=N`: pan and zoom on its own for N seconds, printing
//!   the decoded bytes and rung every second, then quit.
//! - `TURNOUT_MAP_DARK=1`: the dark base map.
//! - `TURNOUT_MAP_SIZE=WxH`: the window size in logical pixels (1200x800).
//!
//! Screenshots: `printf 'screenshot /tmp/map.png\nquit\n' | GPUI_KIT_DRIVER=stdin
//! cargo run -p turnout-app --features driver --example map`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, AsyncApp, Bounds, Entity, QuitMode, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use turnout_app::map::basemap::BaseMap;
use turnout_app::map::disk_cache::{BASEMAP_CACHE_BYTES, DiskTileCache};
use turnout_app::map::fixture::{FixtureGeocoder, FixtureTiles};
use turnout_app::map::http::HttpTileSource;
use turnout_app::map::layer::{GroupTiles, OrmPreview};
use turnout_app::map::search::Nominatim;
use turnout_app::map::source::TileSource;
use turnout_app::map::view::MemoryViewStore;
use turnout_app::map::{MapServices, TileMap};

const WINDOW_WIDTH: f32 = 1200.0;
const WINDOW_HEIGHT: f32 = 800.0;
const ORM_PORT: u16 = 17854;
const ORM_STYLE: &str = "orm";
const ORM_QUERY: &str = "tracks=usage";
const FIXTURE_GROUP_URL: &str = "http://127.0.0.1:17855/{z}/{x}/{y}";
const FIXTURE_KEY: &str = "fixture";
const PAN_FRAME: Duration = Duration::from_millis(16);
const PAN_PX_PER_FRAME: f64 = 12.0;
/// Each pan leg runs this long before the direction turns and the zoom steps.
const LEG: Duration = Duration::from_secs(3);
const ZOOM_STEP: f64 = 0.5;
const REPORT_EVERY: Duration = Duration::from_secs(1);

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a tokio runtime");
    let live = flag("TURNOUT_MAP_LIVE");
    let dark = flag("TURNOUT_MAP_DARK");
    let pan_secs = std::env::var("TURNOUT_MAP_PAN_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let handle = runtime.handle().clone();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            turnout_app::theme::init(cx);
            let (services, base) = services(live, dark, &handle);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    window_size(),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Turnout map".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, move |window, cx| {
                let map = cx.new(|cx| TileMap::new(services, base, window, cx));
                map.update(cx, |map, cx| {
                    map.set_orm(
                        Some(OrmPreview {
                            port: ORM_PORT,
                            style: ORM_STYLE.into(),
                            query: ORM_QUERY.into(),
                            visible: true,
                        }),
                        cx,
                    );
                    if !live {
                        map.set_groups(&[fixture_group()], cx);
                    }
                });
                map
            });
            cx.spawn(async move |cx| match opening.await {
                Ok((_, map)) => {
                    if let Some(secs) = pan_secs {
                        // A window behind others gets no frames on macOS.
                        cx.update(|cx| cx.activate(true));
                        auto_pan(map, Duration::from_secs(secs), cx).await;
                    }
                }
                Err(e) => {
                    eprintln!("open_window failed: {e:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    drop(runtime);
}

fn window_size() -> gpui::Size<gpui::Pixels> {
    let (width, height) = std::env::var("TURNOUT_MAP_SIZE")
        .ok()
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((WINDOW_WIDTH, WINDOW_HEIGHT));
    size(px(width), px(height))
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

fn services(live: bool, dark: bool, runtime: &tokio::runtime::Handle) -> (MapServices, BaseMap) {
    let views = Arc::new(MemoryViewStore::default());
    if !live {
        let services = MapServices {
            tiles: Arc::new(FixtureTiles::solid()),
            geocoder: Arc::new(FixtureGeocoder::new(Ok(Vec::new()))),
            views,
        };
        let base = BaseMap::Carto {
            dark,
            key: FIXTURE_KEY.into(),
        };
        return (services, base);
    }
    let cache = DiskTileCache::default_path()
        .and_then(|path| DiskTileCache::open(&path, BASEMAP_CACHE_BYTES).ok())
        .map(Arc::new);
    let tiles: Arc<dyn TileSource> =
        Arc::new(HttpTileSource::new(runtime.clone(), cache).expect("an HTTP client"));
    let geocoder = Arc::new(Nominatim::new(runtime.clone(), None).expect("an HTTP client"));
    let services = MapServices {
        tiles,
        geocoder,
        views,
    };
    (services, BaseMap::for_theme(dark, Some(ORM_PORT)))
}

fn fixture_group() -> GroupTiles {
    GroupTiles {
        id: 1,
        tile_url: FIXTURE_GROUP_URL.into(),
        bounds: None,
        revision: 0,
        visible: true,
    }
}

/// Pans in legs that turn by a quarter each time, zooming in and out between
/// legs, printing the decoded bytes once a second, then quits.
async fn auto_pan(map: Entity<TileMap>, length: Duration, cx: &mut AsyncApp) {
    let start = Instant::now();
    let mut last_report = start;
    let mut peak = 0usize;
    while start.elapsed() < length {
        cx.background_executor().timer(PAN_FRAME).await;
        let leg = (start.elapsed().as_secs_f64() / LEG.as_secs_f64()) as u64;
        let (dx, dy) = match leg % 4 {
            0 => (-PAN_PX_PER_FRAME, 0.0),
            1 => (0.0, -PAN_PX_PER_FRAME),
            2 => (PAN_PX_PER_FRAME, 0.0),
            _ => (0.0, PAN_PX_PER_FRAME),
        };
        let zoom = if leg.is_multiple_of(2) {
            ZOOM_STEP
        } else {
            -ZOOM_STEP
        };
        let turned = start.elapsed().as_secs_f64() % LEG.as_secs_f64() < PAN_FRAME.as_secs_f64();
        let (bytes, rung, renders) = map.update(cx, |map, cx| {
            map.pan_by(dx, dy, cx);
            if turned {
                map.zoom_by(zoom, cx);
            }
            (map.decoded_bytes(), map.rung(), map.renders())
        });
        peak = peak.max(bytes);
        if last_report.elapsed() >= REPORT_EVERY {
            last_report = Instant::now();
            // Stay in front: macOS stops drawing a window hidden behind others.
            cx.update(|cx| cx.activate(true));
            println!(
                "t={:.0}s decoded={:.1}MiB peak={:.1}MiB rung={rung:?} renders={renders}",
                start.elapsed().as_secs_f64(),
                mib(bytes),
                mib(peak)
            );
        }
    }
    println!("PAN DONE peak_decoded={:.1}MiB", mib(peak));
    cx.update(|cx| cx.quit());
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / f64::from(1u32 << 20)
}
