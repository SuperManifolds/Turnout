//! Pixel snapshots of the map, drawn by GPUI's real offscreen renderer (Metal
//! on macOS, wgpu on Linux) from fixture tiles. Each case checks every pixel
//! of a region clear of the controls against the colours the fixture tiles
//! must produce there.

fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    snapshots::run();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!("snapshots: GPUI has no offscreen renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod snapshots {
    use std::sync::Arc;

    use gpui::{AppContext as _, HeadlessAppContext, Task, px, size};
    use gpui_kit::test::TestWindowExt as _;
    use image::RgbaImage;
    use turnout_app::map::basemap::BaseMap;
    use turnout_app::map::fixture::{FixtureGeocoder, FixtureTiles, Kind};
    use turnout_app::map::layer::OrmPreview;
    use turnout_app::map::view::{MapView, MemoryViewStore};
    use turnout_app::map::{MapServices, TileMap};

    const SIDE: f32 = 512.0;
    const QUADRANTS: &[u8] = include_bytes!("fixtures/base-quadrants-256.png");
    const BASE_SOLID: &[u8] = include_bytes!("fixtures/base-solid-256.png");
    const ORM_SOLID: &[u8] = include_bytes!("fixtures/orm-solid-512.png");
    /// The quadrant colours of `base-quadrants-256.png`: top left, top right,
    /// bottom left, bottom right.
    const QUADRANT_COLOURS: [[u8; 3]; 4] =
        [[200, 60, 60], [60, 170, 80], [60, 90, 200], [120, 120, 120]];
    const BASE_COLOUR: [f64; 3] = [214.0, 220.0, 226.0];
    const ORM_COLOUR: [f64; 3] = [200.0, 40.0, 40.0];
    const ORM_ALPHA: f64 = 128.0 / 255.0;
    const ORM_OPACITY: f64 = 0.85;
    /// Largest per-channel difference allowed from blending and rounding.
    const TOLERANCE: u8 = 3;
    /// Region clear of the search box (top), zoom buttons and attribution
    /// (bottom), in logical pixels.
    const CLEAR_TOP: u32 = 96;
    const CLEAR_BOTTOM: u32 = 400;
    /// Pixels on each side of a quadrant edge left out of exact checks.
    const EDGE_MARGIN: u32 = 2;

    pub fn run() {
        quadrant_tiles_land_where_their_ids_say();
        println!("snapshots: quadrant_tiles_land_where_their_ids_say ok");
        magnified_tile_boundaries_match_the_interior();
        println!("snapshots: magnified_tile_boundaries_match_the_interior ok");
        fractional_zoom_shows_no_seams_and_applies_opacity();
        println!("snapshots: fractional_zoom_shows_no_seams_and_applies_opacity ok");
    }

    fn ready<T: 'static>(task: Task<T>) -> T {
        use std::future::Future as _;
        let mut task = std::pin::pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(output) => output,
            std::task::Poll::Pending => panic!("the task has not finished"),
        }
    }

    /// Draws the map at `view` from `tiles` and returns the rendered pixels and
    /// the display scale.
    fn render(tiles: FixtureTiles, view: MapView, orm: bool) -> (RgbaImage, f64) {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(gpui_kit::assets::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let services = MapServices {
            tiles: Arc::new(tiles),
            geocoder: Arc::new(FixtureGeocoder::new(Ok(Vec::new()))),
            views: Arc::new(MemoryViewStore::new(Some(view))),
        };
        let base = BaseMap::Carto {
            dark: false,
            key: "fixture".into(),
        };
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                        origin: gpui::Point::default(),
                        size: size(px(SIDE), px(SIDE)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| TileMap::new(services, base, window, cx)),
            )
        });
        cx.run_until_parked();
        let (handle, map) = ready(opening).expect("window opens");
        if orm {
            cx.update(|cx| {
                map.update(cx, |map, cx| {
                    map.set_orm(
                        Some(OrmPreview {
                            port: 17854,
                            style: "orm".into(),
                            query: "tracks=usage".into(),
                            visible: true,
                        }),
                        cx,
                    );
                });
            });
        }
        // Lay out, fetch, decode, then draw the arrived tiles.
        for _ in 0..4 {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("window is open");
            cx.run_until_parked();
        }
        let image = cx
            .capture_screenshot(handle)
            .expect("offscreen rendering must be available");
        let scale = f64::from(image.width()) / f64::from(SIDE);
        let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("snapshots");
        let _ = std::fs::create_dir_all(&out);
        let _ = image.save(out.join(format!("map-z{}.png", view.zoom)));
        (image, scale)
    }

    fn close(actual: [u8; 3], expected: [u8; 3]) -> bool {
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| a.abs_diff(e) <= TOLERANCE)
    }

    fn pixel(image: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
        let p = image.get_pixel(x, y).0;
        [p[0], p[1], p[2]]
    }

    /// At zoom 3 on the world centre, base tiles (level 4) are drawn at exactly
    /// 256 logical px with an edge on the view's centre, so each 128 px block
    /// shows one quadrant colour.
    fn quadrant_tiles_land_where_their_ids_say() {
        let tiles = FixtureTiles::default()
            .with(Kind::Base, 1, QUADRANTS.to_vec())
            .with(Kind::Base, 2, QUADRANTS.to_vec());
        let view = MapView {
            lng: 0.0,
            lat: 0.0,
            zoom: 3.0,
        };
        let (image, scale) = render(tiles, view, false);
        let mut wrong = 0usize;
        let mut first = None;
        for y in CLEAR_TOP..CLEAR_BOTTOM {
            for x in 0..(SIDE as u32) {
                let (qx, qy) = ((x % 256) / 128, (y % 256) / 128);
                let near_edge = [x % 128, y % 128]
                    .iter()
                    .any(|v| *v < EDGE_MARGIN || *v >= 128 - EDGE_MARGIN);
                if near_edge {
                    continue;
                }
                let expected = QUADRANT_COLOURS[(qy * 2 + qx) as usize];
                let actual = pixel(
                    &image,
                    (f64::from(x) * scale) as u32,
                    (f64::from(y) * scale) as u32,
                );
                if !close(actual, expected) {
                    wrong += 1;
                    first.get_or_insert((x, y, actual, expected));
                }
            }
        }
        assert_eq!(wrong, 0, "{wrong} pixels off, first {first:?}");
    }

    fn solid_tiles() -> FixtureTiles {
        FixtureTiles::default()
            .with(Kind::Base, 1, BASE_SOLID.to_vec())
            .with(Kind::Base, 2, BASE_SOLID.to_vec())
            .with(Kind::Orm, 1, ORM_SOLID.to_vec())
            .with(Kind::Orm, 2, ORM_SOLID.to_vec())
    }

    /// Centre a 3 x 3 cover on the middle of a level-4 tile. The shared
    /// edges fall between device pixels, and linear filtering reaches
    /// beyond each tile unless its atlas neighbours are kept out.
    fn magnified_tile_boundaries_match_the_interior() {
        use turnout_core::web_mercator::{WorldPoint, unproject};

        let centre = 8.5 / 16.0;
        let point = unproject(WorldPoint {
            x: centre,
            y: centre,
        });
        let view = MapView {
            lng: point.lng,
            lat: point.lat,
            zoom: 3.1,
        };
        let (image, scale) = render(solid_tiles(), view, true);
        let middle = f64::from(image.width()) / 2.0;
        let half_tile = view.camera().world_size() / 16.0 * scale / 2.0;
        let expected = pixel(&image, middle as u32, middle as u32);
        for edge in [middle - half_tile, middle + half_tile] {
            let boundary = edge.round() as u32;
            for i in boundary - EDGE_MARGIN..boundary + EDGE_MARGIN {
                for x in 0..image.width() {
                    assert!(close(pixel(&image, x, i), expected), "row seam at {x},{i}");
                }
                for y in
                    (f64::from(CLEAR_TOP) * scale) as u32..(f64::from(CLEAR_BOTTOM) * scale) as u32
                {
                    assert!(
                        close(pixel(&image, i, y), expected),
                        "column seam at {i},{y}"
                    );
                }
            }
        }
    }

    /// At a fractional zoom the base (256 px) and ORM (512 px) tiles are scaled
    /// and their edges fall between device pixels. Solid tiles must still
    /// cover the view with one colour: no background, no darker seams, and the
    /// rail overlay at 0.85 opacity over the base.
    fn fractional_zoom_shows_no_seams_and_applies_opacity() {
        let view = MapView {
            lng: 8.53,
            lat: 52.03,
            zoom: 12.37,
        };
        let (image, scale) = render(solid_tiles(), view, true);
        let alpha = ORM_ALPHA * ORM_OPACITY;
        let expected: [u8; 3] = std::array::from_fn(|i| {
            (ORM_COLOUR[i] * alpha + BASE_COLOUR[i] * (1.0 - alpha)).round() as u8
        });
        let top = (f64::from(CLEAR_TOP) * scale) as u32;
        let bottom = (f64::from(CLEAR_BOTTOM) * scale) as u32;
        let mut wrong = 0usize;
        let mut first = None;
        for y in top..bottom {
            for x in 0..image.width() {
                let actual = pixel(&image, x, y);
                if !close(actual, expected) {
                    wrong += 1;
                    first.get_or_insert((x, y, actual));
                }
            }
        }
        assert_eq!(
            wrong, 0,
            "{wrong} pixels differ from {expected:?}, first {first:?}"
        );
    }
}
