use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use turnout_core::map_camera::{Camera, Viewport};
use turnout_core::tile_budget::{DECODED_BUDGET, Density, Rung, decoded_budget};
use turnout_core::web_mercator::{LngLat, LngLatBounds, project};

use super::basemap::BaseMap;
use super::fixture::{FixtureGeocoder, FixtureTiles, Kind};
use super::layer::{GroupTiles, LayerKey, OrmPreview};
use super::search::Place;
use super::store::TileKey;
use super::view::{MapView, MemoryViewStore, ViewStore};
use super::{IDLE_DELAY, MapServices, TileMap};

const SIDE: f32 = 512.0;
const ORM_PORT: u16 = 17854;
/// Screens panned across in the budget test, enough to fill the budget.
const PAN_SCREENS: usize = 20;

struct Harness<'a> {
    map: gpui::Entity<TileMap>,
    cx: &'a mut VisualTestContext,
    tiles: Arc<FixtureTiles>,
    views: Arc<MemoryViewStore>,
}

fn open(cx: &mut TestAppContext, view: MapView, base: BaseMap) -> Harness<'_> {
    open_with(cx, view, base, FixtureGeocoder::new(Ok(Vec::new())))
}

fn open_with(
    cx: &mut TestAppContext,
    view: MapView,
    base: BaseMap,
    geocoder: FixtureGeocoder,
) -> Harness<'_> {
    open_with_tiles(cx, view, base, geocoder, FixtureTiles::solid())
}

fn open_with_tiles(
    cx: &mut TestAppContext,
    view: MapView,
    base: BaseMap,
    geocoder: FixtureGeocoder,
    tiles: FixtureTiles,
) -> Harness<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tiles = Arc::new(tiles);
    let views = Arc::new(MemoryViewStore::new(Some(view)));
    let services = MapServices {
        tiles: tiles.clone(),
        geocoder: Arc::new(geocoder),
        views: views.clone(),
    };
    let (map, cx) = cx.add_window_view(|window, cx| TileMap::new(services, base, window, cx));
    cx.simulate_resize(size(px(SIDE), px(SIDE)));
    cx.run_until_parked();
    Harness {
        map,
        cx,
        tiles,
        views,
    }
}

fn orm() -> OrmPreview {
    OrmPreview {
        port: ORM_PORT,
        style: "orm".into(),
        query: "tracks=usage".into(),
        visible: true,
    }
}

fn keyed_base() -> BaseMap {
    BaseMap::Carto {
        dark: false,
        key: "fixture".into(),
    }
}

fn centre_view(zoom: f64) -> MapView {
    MapView {
        lng: 0.0,
        lat: 0.0,
        zoom,
    }
}

impl Harness<'_> {
    fn with_orm(self) -> Self {
        self.map
            .update(self.cx, |map, cx| map.set_orm(Some(orm()), cx));
        self.cx.run_until_parked();
        self
    }

    fn camera(&mut self) -> Camera {
        self.map.read_with(self.cx, |map, _| map.camera())
    }

    fn painted(&mut self, layer: LayerKey) -> BTreeSet<(u8, u32, u32)> {
        self.map.read_with(self.cx, |map, _| {
            map.painted()
                .iter()
                .filter(|k| k.layer == layer)
                .map(|k: &TileKey| (k.id.z, k.id.x, k.id.y))
                .collect()
        })
    }

    fn viewport(&mut self) -> Viewport {
        self.map
            .read_with(self.cx, |map, _| map.viewport().expect("laid out"))
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        let (from, to) = (point(px(from.0), px(from.1)), point(px(to.0), px(to.1)));
        self.cx.simulate_event(MouseDownEvent {
            position: from,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        self.cx.simulate_event(MouseMoveEvent {
            position: to,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
        self.cx.simulate_event(MouseUpEvent {
            position: to,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        self.cx.run_until_parked();
    }
}

#[gpui::test]
fn a_fixed_viewport_draws_the_expected_tiles(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(2.0), keyed_base()).with_orm();
    // At 2x both layers use level 3: the 512 px viewport spans two
    // 256 logical px tiles across and down, centred on (4, 4).
    let tiles: BTreeSet<_> = [(3, 3, 3), (3, 4, 3), (3, 3, 4), (3, 4, 4)].into();
    assert_eq!(h.painted(LayerKey::Orm), tiles);
    assert_eq!(h.painted(LayerKey::Base), tiles);

    let urls: BTreeSet<String> = h.tiles.requests().into_iter().map(|r| r.url).collect();
    // ORM tiles are always `@1x`, whatever the window's scale; y comes before x.
    let orm_url = "http://127.0.0.1:17854/orm/3/3/4@1x.png?tracks=usage".to_owned();
    assert!(urls.contains(&orm_url), "{urls:?}");
    assert!(
        urls.iter()
            .any(|u| u.starts_with("https://a.basemaps.cartocdn.com/rastertiles/light_all/3/4/4")),
        "{urls:?}"
    );
}

#[gpui::test]
fn a_map_source_is_drawn_inside_its_bounds_only(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(2.0), BaseMap::None);
    let group = GroupTiles {
        id: 1,
        tile_url: "http://127.0.0.1:17854/{z}/{x}/{y}".into(),
        // The north-east quarter of the world.
        bounds: Some(LngLatBounds {
            west: 0.5,
            south: 0.5,
            east: 179.0,
            north: 80.0,
        }),
        revision: 0,
        visible: true,
    };
    h.map.update(h.cx, |map, cx| map.set_groups(&[group], cx));
    h.cx.run_until_parked();
    let drawn: BTreeSet<_> = [(4, 8, 6), (4, 8, 7), (4, 9, 6), (4, 9, 7)].into();
    assert_eq!(h.painted(LayerKey::Group(1)), drawn);
}

#[gpui::test]
fn a_resize_is_drawn_at_the_new_size_in_the_same_render(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(2.0), keyed_base()).with_orm();
    let renders = |h: &mut Harness| h.map.read_with(h.cx, |map, _| map.renders());
    let before = renders(&mut h);
    // Smaller than the view at open, so every tile it needs is loaded already
    // and only the resize itself renders.
    h.cx.simulate_resize(size(px(384.0), px(256.0)));
    h.cx.run_until_parked();
    assert_eq!(renders(&mut h) - before, 1, "one render per resize");
    assert_eq!(
        h.viewport(),
        Viewport {
            width: 384.0,
            height: 256.0
        }
    );
    // Both dimensions still cross the centre of the level 3 grid.
    let orm: BTreeSet<_> = [(3, 3, 3), (3, 4, 3), (3, 3, 4), (3, 4, 4)].into();
    assert_eq!(h.painted(LayerKey::Orm), orm);
}

#[gpui::test]
fn the_rendered_base_map_is_fetched_from_the_orm_server(cx: &mut TestAppContext) {
    let base = BaseMap::Rendered {
        dark: false,
        port: ORM_PORT,
    };
    let mut h = open(cx, centre_view(2.0), base);
    // The rail overlay's high-density grid: tiles 3..=4 at level 3.
    let tiles: BTreeSet<_> = [(3, 3, 3), (3, 4, 3), (3, 3, 4), (3, 4, 4)].into();
    assert_eq!(h.painted(LayerKey::Base), tiles);
    let urls: BTreeSet<String> = h.tiles.requests().into_iter().map(|r| r.url).collect();
    assert!(
        urls.contains("http://127.0.0.1:17854/basemap/light/3/3/4.png"),
        "{urls:?}"
    );
}

#[gpui::test]
fn without_a_key_nothing_is_fetched_for_the_base_map(cx: &mut TestAppContext) {
    let base = BaseMap::Carto {
        dark: false,
        key: String::new(),
    };
    let mut h = open(cx, centre_view(2.0), base).with_orm();
    assert!(h.tiles.requests().iter().all(|r| r.layer == LayerKey::Orm));
    assert!(h.painted(LayerKey::Base).is_empty());
    assert!(!h.painted(LayerKey::Orm).is_empty());
}

#[gpui::test]
fn dragging_moves_the_map_with_the_pointer(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(14.0), BaseMap::None);
    let vp = h.viewport();
    let grabbed = h.camera().screen_to_world(vp, 200.0, 300.0);
    h.drag((200.0, 300.0), (260.0, 280.0));
    let (x, y) = h.camera().world_to_screen(vp, grabbed);
    assert!(
        (x - 260.0).abs() < 1e-6 && (y - 280.0).abs() < 1e-6,
        "({x}, {y})"
    );
}

#[gpui::test]
fn wheel_zoom_keeps_the_point_under_the_cursor(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(10.0), BaseMap::None);
    let vp = h.viewport();
    let before = h.camera();
    let anchor = (120.0, 400.0);
    let under = before.screen_to_world(vp, anchor.0, anchor.1);
    h.cx.simulate_event(ScrollEvent {
        position: point(px(anchor.0 as f32), px(anchor.1 as f32)),
        delta: ScrollDelta::Lines(point(0.0, 2.0)),
        ..ScrollEvent::default()
    });
    h.cx.run_until_parked();
    let after = h.camera();
    assert!((after.zoom - before.zoom - 0.5).abs() < 1e-9);
    let (x, y) = after.world_to_screen(vp, under);
    assert!(
        (x - anchor.0).abs() < 1e-6 && (y - anchor.1).abs() < 1e-6,
        "({x}, {y})"
    );
}

#[gpui::test]
fn double_click_zooms_in_one_level(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(10.0), BaseMap::None);
    h.cx.simulate_event(MouseDownEvent {
        position: point(px(100.0), px(100.0)),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    h.cx.run_until_parked();
    assert!((h.camera().zoom - 11.0).abs() < 1e-9);
}

#[gpui::test]
fn the_camera_is_saved_once_it_settles(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(10.0), BaseMap::None);
    h.drag((200.0, 200.0), (300.0, 250.0));
    assert_eq!(
        h.views.load(),
        Some(centre_view(10.0)),
        "not saved while moving"
    );
    h.cx.executor().advance_clock(IDLE_DELAY);
    h.cx.run_until_parked();
    let camera = h.camera();
    assert_eq!(h.views.load(), Some(MapView::of(&camera)));
}

#[gpui::test]
fn an_idle_map_does_not_redraw(cx: &mut TestAppContext) {
    let h = open(cx, centre_view(3.0), keyed_base()).with_orm();
    h.cx.executor().advance_clock(IDLE_DELAY * 4);
    h.cx.run_until_parked();
    let renders = h.map.read_with(h.cx, |map, _| map.renders());
    h.cx.executor().advance_clock(IDLE_DELAY * 4);
    h.cx.run_until_parked();
    assert_eq!(h.map.read_with(h.cx, |map, _| map.renders()), renders);
}

#[gpui::test]
fn a_busy_orm_server_is_asked_again_with_backoff_and_no_redraws(cx: &mut TestAppContext) {
    let tiles = FixtureTiles::solid().evicting(Kind::Orm);
    let geocoder = FixtureGeocoder::new(Ok(Vec::new()));
    let h = open_with_tiles(cx, centre_view(3.0), keyed_base(), geocoder, tiles).with_orm();
    let orm_requests = |h: &Harness| {
        h.tiles
            .requests()
            .into_iter()
            .filter(|r| r.layer == LayerKey::Orm)
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    let asked = orm_requests(&h);
    let in_view = asked.iter().collect::<BTreeSet<_>>().len();
    assert!(in_view > 0, "the overlay asked for its tiles");
    let renders = h.map.read_with(h.cx, |map, _| map.renders());
    // 204s at 0.25, 0.75, 1.75, 3.75 and 7.75 s: five retries per tile in 10 s.
    for _ in 0..40 {
        h.cx.executor().advance_clock(Duration::from_millis(250));
        h.cx.run_until_parked();
    }
    assert_eq!(
        h.map.read_with(h.cx, |map, _| map.renders()),
        renders,
        "a 204 changes nothing on screen"
    );
    let retried = orm_requests(&h).len() - asked.len();
    assert_eq!(retried, 5 * in_view);
}

fn source(id: u32) -> GroupTiles {
    GroupTiles {
        id,
        tile_url: format!("http://127.0.0.1:{}/{{z}}/{{x}}/{{y}}", 17855 + id),
        bounds: None,
        revision: 0,
        visible: true,
    }
}

#[gpui::test]
fn two_sources_and_rail_cover_reference_views(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(12.0), keyed_base()).with_orm();
    h.map
        .update(h.cx, |map, cx| map.set_groups(&[source(1), source(2)], cx));
    let retina = Rung::Floor {
        rail: Density::Sharp,
        sources: Density::Sharp,
        base: Density::Half,
    };
    for (width, height, scale, rung, orm, source, base) in [
        (
            1512.0,
            982.0,
            2.0,
            retina,
            (13, 3, 2),
            (14, 6, 4),
            (12, 2, 1),
        ),
        (
            2560.0,
            1440.0,
            1.0,
            Rung::L2,
            (12, 3, 2),
            (13, 5, 3),
            (13, 5, 3),
        ),
        (
            3008.0,
            1692.0,
            2.0,
            Rung::Floor {
                rail: Density::Sharp,
                sources: Density::Half,
                base: Density::Half,
            },
            (13, 6, 4),
            (12, 3, 2),
            (12, 3, 2),
        ),
    ] {
        h.cx.simulate_scale_factor_change(scale);
        h.cx.simulate_resize(size(px(width), px(height)));
        h.cx.run_until_parked();
        h.map.read_with(h.cx, |map, _| {
            assert_eq!(map.rung(), rung);
            assert!(map.decoded_bytes() <= DECODED_BUDGET);
            assert_eq!(map.backlog, Vec::<TileKey>::new());
        });
        // All covers straddle the world centre. The rail tiles draw at
        // 256 logical px on Retina, 512 logical px on a 1x display.
        let expected = |level: u8, cols, rows| {
            let mid = 1u32 << (level - 1);
            (mid - rows..mid + rows)
                .flat_map(|y| (mid - cols..mid + cols).map(move |x| (level, x, y)))
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(h.painted(LayerKey::Orm), expected(orm.0, orm.1, orm.2));
        assert_eq!(h.painted(LayerKey::Base), expected(base.0, base.1, base.2));
        for key in [LayerKey::Group(1), LayerKey::Group(2)] {
            assert_eq!(h.painted(key), expected(source.0, source.1, source.2));
        }
    }
}

/// Replace an uploaded identity with a cold one. The real headless atlas must
/// miss even though the tile is still in the map's LRU.
fn cold_tile(map: &mut TileMap, key: TileKey) -> gpui::ImageId {
    let tile = map.store.image_mut(&key).expect("cached tile");
    assert!(tile.upload.is_none(), "paint released the CPU pixels");
    tile.image = Arc::new(gpui::UploadedImage::new(tile.image.size()));
    tile.image.id()
}

#[gpui::test]
fn repeated_atlas_misses_recover_once_without_fetching(cx: &mut TestAppContext) {
    let h = open(cx, centre_view(3.0), keyed_base());
    let requests = h.tiles.requests();
    let (key, id, permit, charged) = h.map.update(h.cx, |map, cx| {
        let key = map.painted()[0];
        let id = cold_tile(map, key);
        let permit = map
            .upload_slots
            .clone()
            .try_acquire_many_owned(super::MAX_UPLOADS as u32)
            .expect("all uploads complete");
        cx.notify();
        (key, id, permit, map.decoded_bytes())
    });
    for _ in 0..3 {
        h.cx.run_until_parked();
        h.map.update(h.cx, |map, cx| {
            let tile = map.store.image(&key).expect("still resident");
            assert!(tile.restoring.is_some());
            assert_eq!(Arc::strong_count(&tile.encoded), 2, "one queued decode");
            cx.notify();
        });
    }
    drop(permit);
    h.cx.run_until_parked();
    h.cx.update(|window, _| assert!(window.has_image_frame_atlas_entry(id, 0)));
    h.map.read_with(h.cx, |map, _| {
        let tile = map.store.image(&key).expect("still resident");
        assert!(tile.upload.is_none() && tile.restoring.is_none());
        assert_eq!(map.upload_slots.available_permits(), super::MAX_UPLOADS);
        assert_eq!(map.decoded_bytes(), charged);
    });
    assert_eq!(h.tiles.requests(), requests);
}

#[gpui::test]
fn a_fallback_can_restore_until_its_revision_is_dropped(cx: &mut TestAppContext) {
    let h = open(cx, centre_view(3.0), BaseMap::None).with_orm();
    let (key, id) = h.map.update(h.cx, |map, cx| {
        let key = map.painted()[0];
        let id = cold_tile(map, key);
        map.services.tiles = Arc::new(FixtureTiles::default());
        let newer = OrmPreview {
            query: "tracks=speed".into(),
            ..orm()
        };
        map.set_orm(Some(newer), cx);
        (key, id)
    });
    h.cx.run_until_parked();
    h.cx.update(|window, _| assert!(window.has_image_frame_atlas_entry(id, 0)));
    let (permit, encoded) = h.map.update(h.cx, |map, cx| {
        assert!(map.painted().contains(&key));
        let permit = map
            .upload_slots
            .clone()
            .try_acquire_many_owned(super::MAX_UPLOADS as u32)
            .expect("uploads idle");
        cold_tile(map, key);
        let encoded = Arc::downgrade(&map.store.image(&key).expect("fallback").encoded);
        cx.notify();
        (permit, encoded)
    });
    h.cx.run_until_parked();
    assert_eq!(encoded.strong_count(), 2);
    h.map.update(h.cx, |map, cx| {
        let newest = OrmPreview {
            query: "tracks=gauge".into(),
            ..orm()
        };
        map.set_orm(Some(newest), cx);
    });
    h.cx.run_until_parked();
    assert_eq!(encoded.strong_count(), 0, "cancels the waiting restore");
    drop(permit);
    h.cx.run_until_parked();
    h.map
        .read_with(h.cx, |map, _| assert!(map.store.image(&key).is_none()));
}

#[gpui::test]
fn one_upload_slot_can_fill_multiple_layers_without_refetching(cx: &mut TestAppContext) {
    let h = open(cx, centre_view(5.0), BaseMap::None);
    h.map.update(h.cx, |map, cx| {
        map.fetch_slots = Arc::new(tokio::sync::Semaphore::new(2));
        map.upload_slots = Arc::new(tokio::sync::Semaphore::new(1));
        map.set_groups(&[source(1), source(2)], cx);
        map.set_orm(Some(orm()), cx);
    });
    h.cx.run_until_parked();
    h.map.read_with(h.cx, |map, _| {
        assert!(map.backlog.is_empty() && map.requests.is_empty());
        assert_eq!(map.fetch_slots.available_permits(), 2);
        assert_eq!(map.upload_slots.available_permits(), 1);
        assert_eq!(h.tiles.requests().len(), map.painted().len());
        for key in map.painted() {
            assert!(map.store.image(key).expect("painted").upload.is_none());
        }
    });
}

#[gpui::test]
fn a_bad_recovery_does_not_refetch_or_spin(cx: &mut TestAppContext) {
    let h = open(cx, centre_view(3.0), keyed_base());
    let requests = h.tiles.requests();
    let key = h.map.update(h.cx, |map, cx| {
        let key = map.painted()[0];
        cold_tile(map, key);
        map.store.image_mut(&key).expect("tile").encoded = Arc::from([]);
        cx.notify();
        key
    });
    h.cx.run_until_parked();
    h.map.read_with(h.cx, |map, _| {
        assert!(!map.painted().contains(&key));
        assert_eq!(map.upload_slots.available_permits(), super::MAX_UPLOADS);
    });
    assert_eq!(h.tiles.requests(), requests);
}

#[gpui::test]
fn report_picture_composites_visible_tiles_without_fetching(cx: &mut TestAppContext) {
    let h = open(cx, centre_view(12.37), keyed_base()).with_orm();
    let mut hidden = source(2);
    hidden.visible = false;
    h.map
        .update(h.cx, |map, cx| map.set_groups(&[source(1), hidden], cx));
    h.cx.run_until_parked();
    let requests = h.tiles.requests().len();
    let compose = h.map.read_with(h.cx, |_, cx| {
        TileMap::current(cx)
            .expect("open preview")
            .read(cx)
            .snapshot()
    });
    h.map.update(h.cx, |map, cx| {
        map.set_base(BaseMap::None, cx);
        map.set_groups(&[], cx);
        map.set_orm(None, cx);
        assert!(map.store.is_empty());
    });
    let picture = compose();
    assert_eq!(picture.dimensions(), (512, 512));
    // Fixture blue at 96/255 over beige, then rail red at 128/255 * 0.85.
    for (x, y) in [(0, 0), (133, 331), (511, 511)] {
        let pixel = picture.get_pixel(x, y).0;
        assert!(
            pixel
                .into_iter()
                .zip([175, 122, 136, 255])
                .all(|(a, b)| a.abs_diff(b) <= 2),
            "{pixel:?}"
        );
    }
    assert_eq!(h.tiles.requests().len(), requests);
}

#[gpui::test]
fn panning_far_stays_inside_the_decoded_budget(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(12.0), keyed_base()).with_orm();
    let mut peak = 0;
    for _ in 0..PAN_SCREENS {
        h.drag((500.0, 260.0), (10.0, 250.0));
        let used = h.map.read_with(h.cx, |map, _| map.decoded_bytes());
        assert!(used <= decoded_budget(0), "{used} bytes decoded");
        peak = peak.max(used);
    }
    assert!(
        peak > decoded_budget(0) / 2,
        "the pan must fill the budget, peak {peak}"
    );
}

#[gpui::test]
fn a_pasted_orm_link_flies_to_its_view(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(3.0), BaseMap::None);
    let search = h.map.read_with(h.cx, |map, _| map.search_box().clone());
    search.update(h.cx, |search, cx| {
        search.submit(
            "https://www.openrailwaymap.org/#view=17.33/55.86/-4.25&style=speed",
            cx,
        );
    });
    h.cx.run_until_parked();
    let camera = h.camera();
    let expected = project(LngLat {
        lng: -4.25,
        lat: 55.86,
    });
    assert!((camera.zoom - 17.33).abs() < 1e-9);
    assert!((camera.center.x - expected.x).abs() < 1e-12);
    assert!((camera.center.y - expected.y).abs() < 1e-12);
}

#[gpui::test]
fn a_search_fits_the_first_place(cx: &mut TestAppContext) {
    let leeds = Place {
        name: "Leeds".into(),
        center: LngLat {
            lng: -1.54,
            lat: 53.80,
        },
        bounds: Some(LngLatBounds {
            west: -1.80,
            south: 53.70,
            east: -1.29,
            north: 53.95,
        }),
    };
    let geocoder = FixtureGeocoder::new(Ok(vec![leeds]));
    let mut h = open_with(cx, centre_view(3.0), BaseMap::None, geocoder);
    let search = h.map.read_with(h.cx, |map, _| map.search_box().clone());
    search.update(h.cx, |search, cx| search.submit("Leeds", cx));
    h.cx.run_until_parked();
    assert!(
        search
            .read_with(h.cx, |search, _| search.status_text())
            .is_none()
    );
    let camera = h.camera();
    let centre = project(LngLat {
        lng: (-1.80 - 1.29) / 2.0,
        lat: 53.8,
    });
    assert!(
        camera.zoom > 9.0 && camera.zoom < 12.0,
        "zoom {}",
        camera.zoom
    );
    assert!((camera.center.x - centre.x).abs() < 1e-4);
}

#[gpui_kit::test]
fn alternate_results_can_be_reopened_chosen_or_dismissed(cx: &mut TestAppContext) {
    use super::search_box::SearchBox;
    use gpui::AppContext as _;
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    cx.update(gpui_kit::init);
    let places = ["Oslo S", "Oslo Central Station"].map(|name| Place {
        name: name.to_owned(),
        center: LngLat {
            lng: 10.75,
            lat: 59.91,
        },
        bounds: None,
    });
    let geocoder = Arc::new(FixtureGeocoder::new(Ok(places.to_vec())));
    let handle = cx.open_window(size(px(SIDE), px(SIDE)), |window, cx| {
        Root::new(
            cx.new(|cx| SearchBox::new(geocoder, window, cx)),
            window,
            cx,
        )
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("map-query", cx);
        window.input("Oslo S", cx);
        window.press("enter", cx);
    })
    .expect("search box");
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = ("search-result", 1_usize);
        assert!(window.try_find(row).is_none());
        window.click("more-places", cx);
        assert!(window.try_find(row).is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find(row).is_none());
        window.click("more-places", cx);
        window.click(row, cx);
        window.render_frame(cx);
        assert!(window.try_find(row).is_none());
    })
    .expect("search box");
}

#[gpui::test]
fn clicking_the_map_dismisses_a_search_message(cx: &mut TestAppContext) {
    let mut h = open(cx, centre_view(3.0), BaseMap::None);
    let search = h.map.read_with(h.cx, |map, _| map.search_box().clone());
    search.update(h.cx, |search, cx| search.submit("Leeds", cx));
    h.cx.run_until_parked();
    assert!(search.read_with(h.cx, |s, _| s.status_text()).is_some());
    h.drag((400., 400.), (400., 400.));
    h.cx.run_until_parked();
    assert!(search.read_with(h.cx, |s, _| s.status_text()).is_none());
}

#[gpui::test]
fn a_failed_search_says_so(cx: &mut TestAppContext) {
    let geocoder = FixtureGeocoder::new(Err(super::search::SearchError::Unreachable(
        "offline".into(),
    )));
    let h = open_with(cx, centre_view(3.0), BaseMap::None, geocoder);
    let search = h.map.read_with(h.cx, |map, _| map.search_box().clone());
    search.update(h.cx, |search, cx| search.submit("Leeds", cx));
    h.cx.run_until_parked();
    let status = search.read_with(h.cx, |search, _| search.status_text());
    assert_eq!(
        status.as_deref(),
        Some("Couldn't reach the place search. Check your internet connection.")
    );
}

#[gpui::test]
fn a_full_layer_waits_for_completion_instead_of_retrying(cx: &mut TestAppContext) {
    use super::source::{Fetched, TileError, TileRequest, TileSource};
    use futures::future::BoxFuture;
    struct Pending;
    impl TileSource for Pending {
        fn fetch(&self, _: TileRequest) -> BoxFuture<'static, Result<Fetched, TileError>> {
            Box::pin(std::future::pending())
        }
    }
    let h = open(cx, centre_view(5.0), BaseMap::None);
    h.cx.simulate_resize(size(px(2.0 * SIDE), px(2.0 * SIDE)));
    h.map.update(h.cx, |map, cx| {
        map.services.tiles = Arc::new(Pending);
        map.set_base(keyed_base(), cx);
    });
    h.cx.run_until_parked();
    h.map.update(h.cx, |map, cx| {
        let key = *map
            .backlog
            .iter()
            .find(|key| map.requests.contains_key(*key))
            .expect("a pending request");
        let limit = map.requests.len();
        map.tile_finished(
            key,
            super::store::Outcome::Failed(TileError::Status(503)),
            cx,
        );
        assert_eq!(map.requests.len(), limit);
        assert!(map.retry_wake.is_none());
    });
    h.cx.executor().advance_clock(Duration::from_secs(2));
    h.cx.run_until_parked();
    h.map.update(h.cx, |map, cx| {
        let key = *map
            .backlog
            .iter()
            .find(|key| map.requests.contains_key(*key))
            .expect("a pending request");
        map.tile_finished(key, super::store::Outcome::Empty, cx);
        assert!(map.retry_wake.is_none());
    });
}
