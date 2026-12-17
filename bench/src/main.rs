//! Deterministic render benchmark for the ORM tile pipeline.
//!
//! Renders a fixed set of representative tiles through maplibre-native's
//! `ImageRenderer` (Metal on macOS, Vulkan on Windows/Linux) and reports
//! throughput + latency as JSON. Source tiles are fetched and cached during a
//! warmup pass, so the timed passes measure the render path, not the network.
//!
//! Sweeps the style's layer count so we can see whether per-render cost scales
//! with the number of style layers (fixed per-render overhead) or with the
//! actual geometry drawn.
//!
//! `orm-bench levels` instead checks the Levels option: it renders one London
//! tile with no level band, with only the underground band and with every level,
//! and exits non-zero unless each render draws more than the one before. It also
//! renders the tile with only level -1 and with only level -2, and exits non-zero
//! unless each draws more than no level at all and the two renders differ.
//!
//! `orm-bench glyphs` checks labels in scripts Turnout ships no glyphs for: it
//! renders a sample of Kanto and Bangkok tiles at z10-z14 with only the bundled
//! glyph ranges (the control) and with every other range filled by an empty glyph
//! PBF, as the app materializes them, and exits non-zero unless every filled
//! render succeeds.
//!
//! `orm-bench speed-units [OUT_DIR]` checks the speed unit option: in the Speed
//! view it renders a tile on a British main line tagged in mph and a German one
//! tagged in km/h, each with `speedUnit` set to `tagged` and to `kmh`, and exits
//! non-zero unless both renders change (km/h labels gain their unit). With `OUT_DIR` it also saves
//! the four renders as PNGs there. It then draws each `SPEED_LABEL_CASES` label
//! through the style's km/h expression and the expected text as a literal, and
//! exits non-zero unless every pair renders identically.
//!
//! `orm-bench nimby-scale [OUT_DIR]` checks the NIMBY Rails overlay size option:
//! it renders one tile at `nimbyScale` 100, 140 and 100 again, and exits non-zero
//! unless every render succeeds, 140 draws more than 100 and the two 100 renders
//! match. With `OUT_DIR` it saves the renders as PNGs there.
//!
//! `orm-bench workers TILES_FILE N [HOLD_SECS]` measures N render workers on a
//! tile list, for the memory and throughput budget (see `workers.rs`).
//!
//! `orm-bench visibility [OUT_DIR] [--2x]` checks that one renderer switched
//! between option sets with `global-state`, as the app's workers do, draws what a
//! renderer of each set's specialized style draws (see `visibility.rs`), and
//! `orm-bench visibility-impact OUT_DIR` saves the renders that show how the
//! switch changes symbols at tile seams and with render history.

mod visibility;
mod visibility_impact;
mod workers;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Instant;

use maplibre_native::{
    GlobalStateValue, Image, ImageRenderer, ImageRendererBuilder, RenderingError, ResourceOptions,
    Tile,
};

const STYLE: &str = include_str!("../../crates/turnout-backend/resources/orm/orm.json");
/// The host `build_orm_style.py` bakes into `STYLE` (the app's `STYLE_SOURCE_BASE`).
const STYLE_SOURCE_BASE: &str = "https://openrailwaymap.app";
/// The ORM host the app renders from by default (the app's `DEFAULT_ORM_BASE`).
/// openrailwaymap.app answers maplibre-native's tile requests with 403.
const ORM_BASE: &str = "https://orm.sorlie.io";
/// The bundled SDF glyphs, which the app also loads locally (upstream serves none).
const GLYPHS_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../crates/turnout-backend/resources/orm/glyphs"
);
const TILE_SIZE: u32 = 512;
const CACHE_BYTES: u64 = 512 * 1024 * 1024;
const WARMUP_PASSES: usize = 2;
const TIMED_PASSES: usize = 20;
/// FNV-1a 64-bit offset basis and prime, for the pixel hashes.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The style `global-state` key, band and single levels the `levels` check
/// selects (`turnout_core::orm_levels`).
const LEVELS_KEY: &str = "levels";
const UNDERGROUND: &str = "underground";
const FIRST_BELOW: &str = "-1";
const SECOND_BELOW: &str = "-2";
/// Central London at z14, where Underground lines run in tunnels.
const LEVELS_TILE: (u8, u32, u32) = (14, 8186, 5448);

/// Cities whose rail labels use scripts across the world, as
/// `(name, south, west, north, east)`. Kanto is the view from the first report.
/// Paris, Athens, Moscow, Yerevan and Jaffa use scripts inside the bundled
/// U+0000-05FF and act as controls.
const GLYPHS_AREAS: &[(&str, f64, f64, f64, f64)] = &[
    ("Kanto", 35.50, 139.40, 35.95, 140.15),
    ("Osaka", 34.62, 135.40, 34.78, 135.60),
    ("Seoul", 37.48, 126.88, 37.62, 127.10),
    ("Beijing", 39.85, 116.30, 39.98, 116.50),
    ("Shanghai", 31.15, 121.38, 31.30, 121.55),
    ("Hong Kong", 22.27, 114.12, 22.34, 114.22),
    ("Taipei", 25.00, 121.48, 25.10, 121.60),
    ("Bangkok", 13.70, 100.48, 13.78, 100.58),
    ("Phnom Penh", 11.53, 104.88, 11.60, 104.95),
    ("Yangon", 16.76, 96.12, 16.84, 96.20),
    ("Delhi", 28.58, 77.15, 28.70, 77.28),
    ("Kolkata", 22.52, 88.30, 22.62, 88.40),
    ("Chennai", 13.02, 80.20, 13.12, 80.30),
    ("Colombo", 6.88, 79.84, 6.96, 79.90),
    ("Dhaka", 23.70, 90.38, 23.78, 90.44),
    ("Cairo", 30.02, 31.20, 30.10, 31.28),
    ("Tehran", 35.66, 51.36, 35.74, 51.46),
    ("Riyadh", 24.62, 46.66, 24.74, 46.76),
    ("Addis Ababa", 8.97, 38.72, 9.05, 38.80),
    ("Tbilisi", 41.68, 44.76, 41.76, 44.84),
    ("Ulaanbaatar", 47.88, 106.86, 47.94, 106.96),
    ("Paris", 48.83, 2.30, 48.89, 2.40),
    ("Athens", 37.95, 23.70, 38.01, 23.76),
    ("Moscow", 55.72, 37.56, 55.79, 37.68),
    ("Yerevan", 40.15, 44.48, 40.21, 44.54),
    ("Jaffa", 32.03, 34.74, 32.10, 34.80),
];
/// Zooms the glyphs check renders each area at.
const GLYPHS_ZOOMS: &[u8] = &[12, 13, 14];
/// Tiles per area and zoom, at most: an evenly spaced sample of the area's grid.
const GLYPHS_TILES_PER_ZOOM: usize = 6;

const POINTS: &[(f64, f64, u8)] = &[
    (51.512, 7.463, 13),
    (51.512, 7.463, 14),
    (51.512, 7.463, 15),
    (52.525, 13.369, 13),
    (52.525, 13.369, 14),
    (52.525, 13.369, 15),
    (48.140, 11.560, 14),
    (48.140, 11.560, 15),
    (47.378, 8.540, 14),
    (47.378, 8.540, 15),
    (50.943, 6.958, 14),
    (50.943, 6.958, 15),
];

fn tile_xy(lat: f64, lon: f64, z: u8) -> (u32, u32) {
    let n = f64::from(1u32 << z);
    let x = (lon + 180.0) / 360.0 * n;
    let lat_rad = lat.to_radians();
    let y = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (x.floor() as u32, y.floor() as u32)
}

/// `STYLE` specialized to its default options, as the app's renderers load it.
fn specialized_style() -> String {
    let defaults = turnout_core::orm_style::default_state(STYLE).expect("valid style json");
    turnout_core::orm_style::specialize(STYLE, &defaults)
}

/// `STYLE` as the app loads it by default: specialized to the default options,
/// glyphs from the bundled directory, tiles and sprites from `ORM_BASE`.
fn runtime_style() -> String {
    localized(&specialized_style())
}

/// `style` with glyphs from the bundled directory and tiles and sprites from
/// `ORM_BASE`.
fn localized(style: &str) -> String {
    style
        .replace(
            &format!("{STYLE_SOURCE_BASE}/font/"),
            &format!("file://{GLYPHS_DIR}/"),
        )
        .replace(STYLE_SOURCE_BASE, ORM_BASE)
}

/// Returns the runtime style with its `layers` array truncated to the first `n` entries.
fn style_with_layers(n: usize) -> (String, usize) {
    let mut v: serde_json::Value =
        serde_json::from_str(&runtime_style()).expect("valid style json");
    let total = v["layers"].as_array().map_or(0, Vec::len);
    if let Some(layers) = v["layers"].as_array_mut() {
        layers.truncate(n);
    }
    (v.to_string(), total.min(n))
}

fn tile_renderer() -> ImageRenderer<Tile> {
    tile_renderer_at(1.0)
}

/// A tile renderer at `pixel_ratio`: 2 renders each tile with twice the pixels
/// each way, as the preview's `@2x` tiles.
fn tile_renderer_at(pixel_ratio: f32) -> ImageRenderer<Tile> {
    let size = NonZeroU32::new(TILE_SIZE).expect("nonzero tile size");
    let opts = ResourceOptions::default()
        .with_cache_path(std::env::temp_dir().join("orm-bench-cache.db"))
        .with_maximum_cache_size(CACHE_BYTES);
    ImageRendererBuilder::new()
        .with_size(size, size)
        .with_pixel_ratio(pixel_ratio)
        .with_resource_options(opts)
        .build_tile_renderer()
        .expect("failed to build tile renderer (no working GPU/Vulkan backend)")
}

fn bench_style(style: &str, tiles: &[(u8, u32, u32)]) -> (f64, f64, f64) {
    let mut renderer = tile_renderer();
    renderer.load_style_from_json_str(style);

    for _ in 0..WARMUP_PASSES {
        for &(z, x, y) in tiles {
            let _ = renderer.render_tile(z, x, y);
        }
    }

    let mut samples: Vec<f64> = Vec::with_capacity(TIMED_PASSES * tiles.len());
    let wall = Instant::now();
    for _ in 0..TIMED_PASSES {
        for &(z, x, y) in tiles {
            let t = Instant::now();
            if renderer.render_tile(z, x, y).is_ok() {
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    let wall_s = wall.elapsed().as_secs_f64();
    samples.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let p50 = samples[samples.len() / 2];
    (samples.len() as f64 / wall_s, mean, p50)
}

/// `hash` extended FNV-1a style with `bytes`.
fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(hash, |h, &b| (h ^ u64::from(b)).wrapping_mul(FNV_PRIME))
}

/// What a rendered tile draws: its drawn pixels (alpha above zero) and a hash
/// of every pixel.
struct Drawn {
    pixels: usize,
    hash: u64,
}

impl Drawn {
    fn of(img: &Image) -> Self {
        let raw = img.as_image().as_raw();
        let pixels = raw
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] != 0)
            .count();
        Self {
            pixels,
            hash: fnv1a(FNV_OFFSET, raw),
        }
    }
}

/// Renders `LEVELS_TILE` with the `levels` global-state set to `levels`.
fn render_levels(
    renderer: &mut ImageRenderer<Tile>,
    levels: &[&str],
) -> Result<Drawn, RenderingError> {
    let levels = levels.iter().map(|&l| l.to_owned()).collect();
    renderer
        .style()
        .set_global_state(LEVELS_KEY, GlobalStateValue::StringList(levels));
    let (z, x, y) = LEVELS_TILE;
    renderer.render_tile(z, x, y).map(|img| Drawn::of(&img))
}

/// `LEVELS_TILE` rendered with no level, with only the underground band, with
/// every level, and with only level -1 and only level -2.
struct LevelRenders {
    none: Drawn,
    underground: Drawn,
    all: Drawn,
    first_below: Drawn,
    second_below: Drawn,
}

fn level_renders(
    renderer: &mut ImageRenderer<Tile>,
    all_levels: &[&str],
) -> Result<LevelRenders, RenderingError> {
    Ok(LevelRenders {
        none: render_levels(renderer, &[])?,
        underground: render_levels(renderer, &[UNDERGROUND])?,
        all: render_levels(renderer, all_levels)?,
        first_below: render_levels(renderer, &[FIRST_BELOW])?,
        second_below: render_levels(renderer, &[SECOND_BELOW])?,
    })
}

impl LevelRenders {
    /// Whether the Levels option filters the render: only the underground band
    /// draws more than no level (which still draws the layers the option doesn't
    /// gate) and less than every level (the style's `levels` default), and levels
    /// -1 and -2 each draw more than no level and differ from each other.
    fn filters(&self) -> bool {
        let none = self.none.pixels;
        none < self.underground.pixels
            && self.underground.pixels < self.all.pixels
            && none < self.first_below.pixels
            && none < self.second_below.pixels
            && self.first_below.hash != self.second_below.hash
    }
}

/// Whether the Levels option filters the render, per [`LevelRenders::filters`].
fn levels_check() -> bool {
    let style: serde_json::Value = serde_json::from_str(STYLE).expect("valid style json");
    let Some(all_levels) = style["state"][LEVELS_KEY]["default"].as_array() else {
        eprintln!("the style declares no `{LEVELS_KEY}` state");
        return false;
    };
    let all_levels: Vec<&str> = all_levels.iter().filter_map(|l| l.as_str()).collect();
    let mut renderer = tile_renderer();
    // global-state can only be set once the style has loaded.
    if let Err(e) = renderer.load_style_from_json_str(runtime_style()).wait() {
        eprintln!("style failed to load: {e}");
        return false;
    }
    let renders = match level_renders(&mut renderer, &all_levels) {
        Ok(renders) => renders,
        Err(e) => {
            eprintln!("render failed: {e:?}");
            return false;
        }
    };
    let (z, x, y) = LEVELS_TILE;
    let ok = renders.filters();
    let LevelRenders {
        none,
        underground,
        all,
        first_below,
        second_below,
    } = &renders;
    println!(
        "{{\"tile\":\"{z}/{x}/{y}\",\"no_levels_px\":{},\"underground_px\":{},\"all_levels_px\":{},\"level_-1_px\":{},\"level_-1_hash\":\"{:016x}\",\"level_-2_px\":{},\"level_-2_hash\":\"{:016x}\",\"ok\":{ok}}}",
        none.pixels,
        underground.pixels,
        all.pixels,
        first_below.pixels,
        first_below.hash,
        second_below.pixels,
        second_below.hash,
    );
    ok
}

/// The speed unit option's key and values, and the track mode it applies to.
const SPEED_UNIT_KEY: &str = "speedUnit";
const SPEED_UNIT_VALUES: [&str; 2] = ["tagged", "kmh"];
const TRACKS_KEY: &str = "tracks";
const SPEED_TRACKS: &str = "speed";
/// The East Coast Main Line at Peterborough, tagged in mph.
const MPH_POINT: (f64, f64, u8) = (52.574, -0.249, 13);
/// Cologne, tagged in km/h: its labels keep their numbers and gain the unit.
const KMH_POINT: (f64, f64, u8) = (50.943, 6.959, 13);

/// OSM speed labels, as the ORM import writes them, and their km/h text.
const SPEED_LABEL_CASES: &[(&str, &str)] = &[
    ("70 mph", "113 km/h"),
    ("125mph", "201 km/h"),
    ("160", "160 km/h"),
    ("60 mph (40 mph)", "97 km/h (64 km/h)"),
    ("50 mph / 30 mph", "80 km/h / 48 km/h"),
    ("160 / 120", "160 km/h / 120 km/h"),
    ("60 mph / -", "97 km/h / -"),
    ("- (45 mph)", "- (72 km/h)"),
    ("50 mph;30 mph", "50 mph;30 mph"),
    ("160;120", "160;120"),
];
const LABEL_FONT: &str = "OpenRailwayMap-Regular";
const LABEL_TILE: (u8, u32, u32) = (2, 2, 1);

/// The first `case` in `expr` that switches on the speed unit option.
fn speed_unit_case(expr: &serde_json::Value) -> Option<&serde_json::Value> {
    let items = expr.as_array()?;
    let switches = items.first().and_then(serde_json::Value::as_str) == Some("case")
        && items.get(1).is_some_and(|test| test.to_string().contains(SPEED_UNIT_KEY));
    if switches {
        return Some(expr);
    }
    items.iter().find_map(speed_unit_case)
}

/// A style that draws one point at the tile's centre labelled with `text_field`,
/// its `speed_label` property set to `label`.
fn label_style(label: &str, text_field: &serde_json::Value) -> String {
    serde_json::json!({
        "version": 8,
        "glyphs": format!("file://{GLYPHS_DIR}/{{fontstack}}/{{range}}.pbf"),
        "state": {SPEED_UNIT_KEY: {"default": "kmh"}},
        "sources": {"p": {"type": "geojson", "data": {"type": "Feature",
            "geometry": {"type": "Point", "coordinates": [45.0, 40.98]},
            "properties": {"speed_label": label}}}},
        "layers": [{"id": "l", "type": "symbol", "source": "p",
            "layout": {"text-field": text_field, "text-font": [LABEL_FONT], "text-size": 24}}],
    })
    .to_string()
}

fn render_label(label: &str, text_field: &serde_json::Value) -> Result<Drawn, String> {
    let mut renderer = styled_renderer(&label_style(label, text_field))?;
    let (z, x, y) = LABEL_TILE;
    renderer.render_tile(z, x, y).map(|img| Drawn::of(&img)).map_err(|e| format!("{label}: {e:?}"))
}

/// The `SPEED_LABEL_CASES` whose label, drawn through the style's km/h
/// expression, does not render like its expected text.
fn label_mismatches() -> Result<Vec<String>, String> {
    let style: serde_json::Value = serde_json::from_str(STYLE).map_err(|e| e.to_string())?;
    let expr = style["layers"]
        .as_array()
        .and_then(|layers| layers.iter().find_map(|l| speed_unit_case(&l["layout"]["text-field"])))
        .ok_or("no text-field switches on the speed unit option")?
        .clone();
    let mut mismatches = Vec::new();
    for &(label, expected) in SPEED_LABEL_CASES {
        let converted = render_label(label, &expr)?;
        let literal = render_label(label, &serde_json::Value::from(expected))?;
        if converted.pixels == 0 || converted.hash != literal.hash {
            mismatches.push(format!("{label:?} does not render as {expected:?}"));
        }
    }
    Ok(mismatches)
}

/// The tile at `point` rendered with each `SPEED_UNIT_VALUES`, saved as
/// `{name}-{unit}.png` in `out` when given.
fn speed_unit_renders(
    renderer: &mut ImageRenderer<Tile>,
    name: &str,
    point: (f64, f64, u8),
    out: Option<&Path>,
) -> Result<Vec<Drawn>, String> {
    let (lat, lon, z) = point;
    let (x, y) = tile_xy(lat, lon, z);
    SPEED_UNIT_VALUES
        .iter()
        .map(|unit| {
            renderer
                .style()
                .set_global_state(SPEED_UNIT_KEY, GlobalStateValue::String((*unit).to_owned()));
            let img = renderer.render_tile(z, x, y).map_err(|e| format!("{name} {unit}: {e:?}"))?;
            if let Some(dir) = out {
                let path = dir.join(format!("{name}-{unit}.png"));
                img.as_image().save(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Ok(Drawn::of(&img))
        })
        .collect()
}

/// Whether the speed unit option changes both tiles' renders, and every
/// `SPEED_LABEL_CASES` label renders as expected.
fn speed_units_check(out: Option<&Path>) -> bool {
    let mut renderer = tile_renderer();
    // global-state can only be set once the style has loaded.
    if let Err(e) = renderer.load_style_from_json_str(runtime_style()).wait() {
        eprintln!("style failed to load: {e}");
        return false;
    }
    renderer
        .style()
        .set_global_state(TRACKS_KEY, GlobalStateValue::String(SPEED_TRACKS.to_owned()));
    let renders = speed_unit_renders(&mut renderer, "mph", MPH_POINT, out)
        .and_then(|mph| Ok((mph, speed_unit_renders(&mut renderer, "kmh", KMH_POINT, out)?)));
    let (mph, kmh) = match renders {
        Ok(renders) => renders,
        Err(e) => {
            eprintln!("render failed: {e}");
            return false;
        }
    };
    let mph_changes = mph[0].hash != mph[1].hash;
    let kmh_changes = kmh[0].hash != kmh[1].hash;
    let mismatches = label_mismatches().unwrap_or_else(|e| vec![e]);
    let ok = mph_changes && kmh_changes && mph[0].pixels > 0 && kmh[0].pixels > 0 && mismatches.is_empty();
    println!(
        "{}",
        serde_json::json!({
            "mph_tile": {"tagged_px": mph[0].pixels, "kmh_px": mph[1].pixels, "changed": mph_changes},
            "kmh_tile": {"tagged_px": kmh[0].pixels, "kmh_px": kmh[1].pixels, "changed": kmh_changes},
            "labels_checked": SPEED_LABEL_CASES.len(),
            "label_mismatches": mismatches,
            "ok": ok,
        })
    );
    ok
}

/// The NIMBY Rails overlay size option and the sizes the check renders.
const NIMBY_SCALE_KEY: &str = "nimbyScale";
const NIMBY_SCALES: [f64; 3] = [100.0, 140.0, 100.0];
/// Peterborough at z14: main lines, station and line labels.
const NIMBY_SCALE_POINT: (f64, f64, u8) = (52.574, -0.249, 14);

/// Whether the NIMBY scale option renders at every size and enlarges the overlay.
fn nimby_scale_check(out: Option<&Path>) -> bool {
    let mut renderer = tile_renderer();
    // global-state can only be set once the style has loaded.
    if let Err(e) = renderer.load_style_from_json_str(runtime_style()).wait() {
        eprintln!("style failed to load: {e}");
        return false;
    }
    let (lat, lon, z) = NIMBY_SCALE_POINT;
    let (x, y) = tile_xy(lat, lon, z);
    let mut drawn = Vec::new();
    for (i, scale) in NIMBY_SCALES.iter().enumerate() {
        renderer.style().set_global_state(NIMBY_SCALE_KEY, GlobalStateValue::Number(*scale));
        let img = match renderer.render_tile(z, x, y) {
            Ok(img) => img,
            Err(e) => {
                eprintln!("render at {scale} failed: {e:?}");
                return false;
            }
        };
        if let Some(dir) = out {
            let path = dir.join(format!("nimby-scale-{i}-{scale}.png"));
            if let Err(e) = img.as_image().save(&path) {
                eprintln!("{}: {e}", path.display());
            }
        }
        drawn.push(Drawn::of(&img));
    }
    let ok = drawn[1].pixels > drawn[0].pixels && drawn[0].hash == drawn[2].hash;
    println!(
        "{}",
        serde_json::json!({
            "tile": format!("{z}/{x}/{y}"),
            "px_100": drawn[0].pixels, "px_140": drawn[1].pixels, "px_100_again": drawn[2].pixels,
            "repeatable": drawn[0].hash == drawn[2].hash,
            "ok": ok,
        })
    );
    ok
}

/// An evenly spaced sample of each `GLYPHS_AREAS` tile grid at every
/// `GLYPHS_ZOOMS`, each tile with its area name.
fn glyph_tiles() -> Vec<(&'static str, (u8, u32, u32))> {
    let mut tiles = Vec::new();
    for &(name, south, west, north, east) in GLYPHS_AREAS {
        for &z in GLYPHS_ZOOMS {
            let (x0, y0) = tile_xy(north, west, z);
            let (x1, y1) = tile_xy(south, east, z);
            let grid: Vec<(u8, u32, u32)> =
                (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (z, x, y))).collect();
            let step = grid.len().div_ceil(GLYPHS_TILES_PER_ZOOM).max(1);
            tiles.extend(grid.into_iter().step_by(step).map(|tile| (name, tile)));
        }
    }
    tiles
}

/// Copies the bundled glyphs into a fresh directory named `name` under the temp
/// dir and, when `fill` is set, writes an empty glyph PBF for every other range.
fn glyphs_dir(name: &str, fill: bool) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("orm-bench-{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    for stack in std::fs::read_dir(GLYPHS_DIR)? {
        let stack = stack?;
        if !stack.file_type()?.is_dir() {
            continue;
        }
        let target = dir.join(stack.file_name());
        std::fs::create_dir_all(&target)?;
        for file in std::fs::read_dir(stack.path())? {
            let file = file?;
            std::fs::copy(file.path(), target.join(file.file_name()))?;
        }
        if fill {
            fill_ranges(&target, &stack.file_name().to_string_lossy())?;
        }
    }
    Ok(dir)
}

fn fill_ranges(dir: &Path, stack: &str) -> std::io::Result<()> {
    for range in turnout_core::orm_glyphs::glyph_ranges() {
        let path = dir.join(format!("{range}.pbf"));
        if !path.exists() {
            std::fs::write(path, turnout_core::orm_glyphs::empty_glyph_range_pbf(stack, &range))?;
        }
    }
    Ok(())
}

/// A tile renderer with `style` loaded, or why the style failed to load.
fn styled_renderer(style: &str) -> Result<ImageRenderer<Tile>, String> {
    styled_renderer_at(style, 1.0)
}

/// A tile renderer at `pixel_ratio` with `style` loaded, or why the style failed
/// to load.
fn styled_renderer_at(style: &str, pixel_ratio: f32) -> Result<ImageRenderer<Tile>, String> {
    let mut renderer = tile_renderer_at(pixel_ratio);
    renderer
        .load_style_from_json_str(style)
        .wait()
        .map_err(|e| e.to_string())?;
    Ok(renderer)
}

/// Most retries for one tile in a discovery run, each filling one missing range.
const GLYPHS_DISCOVERY_RETRIES: usize = 64;
/// The maplibre-native error for a glyph range file that isn't there.
const MISSING_FILE_ERROR: &str = "Cannot find file ";

/// Tiles rendered, tiles whose first render failed, tiles that drew no pixel (sea,
/// empty land), and in a discovery run each missing `stack/range` with the areas
/// that needed it.
#[derive(Default)]
struct GlyphRun {
    rendered: usize,
    failed: usize,
    blank: Vec<String>,
    missing: BTreeMap<String, BTreeSet<&'static str>>,
}

impl GlyphRun {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "rendered": self.rendered,
            "failed": self.failed,
            "blank": self.blank,
            "missing": self.missing,
        })
    }
}

/// The glyph range file a render error says is missing, if that's the error.
fn missing_glyph_file(error: &RenderingError) -> Option<PathBuf> {
    let text = format!("{error:?}");
    let start = text.find(MISSING_FILE_ERROR)? + MISSING_FILE_ERROR.len();
    let end = text[start..].find(".pbf")? + start + ".pbf".len();
    Some(PathBuf::from(&text[start..end]))
}

/// `stack/range` of a glyph range file path.
fn stack_range(path: &Path) -> String {
    let range = path
        .file_stem()
        .map_or_default(|s| s.to_string_lossy().into_owned());
    let stack = path
        .parent()
        .and_then(Path::file_name)
        .map_or_default(|s| s.to_string_lossy().into_owned());
    format!("{stack}/{range}")
}

/// Renders one tile, rebuilding the renderer after a failure as the app's workers
/// do. With `discover`, each missing glyph range is recorded in `run`, filled with
/// an empty glyph PBF and the tile retried. Returns whether the first render worked.
fn render_glyph_tile(
    renderer: &mut Option<ImageRenderer<Tile>>,
    style: &str,
    area: &'static str,
    (z, x, y): (u8, u32, u32),
    discover: bool,
    run: &mut GlyphRun,
) -> Result<bool, String> {
    for attempt in 0..=GLYPHS_DISCOVERY_RETRIES {
        let mut r = match renderer.take() {
            Some(r) => r,
            None => styled_renderer(style)?,
        };
        match r.render_tile(z, x, y) {
            Ok(img) => {
                if Drawn::of(&img).pixels == 0 {
                    run.blank.push(format!("{area} {z}/{x}/{y}"));
                }
                *renderer = Some(r);
                return Ok(attempt == 0);
            }
            Err(e) => {
                let missing = missing_glyph_file(&e);
                let Some(path) = missing.filter(|_| discover) else {
                    println!(
                        "{}",
                        serde_json::json!({ "area": area, "tile": format!("{z}/{x}/{y}"), "error": format!("{e:?}") })
                    );
                    return Ok(false);
                };
                run.missing.entry(stack_range(&path)).or_default().insert(area);
                let stack = path.parent().and_then(Path::file_name).map(|s| s.to_string_lossy().into_owned());
                let range = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                let (Some(stack), Some(range)) = (stack, range) else { return Ok(false) };
                std::fs::write(&path, turnout_core::orm_glyphs::empty_glyph_range_pbf(&stack, &range))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(false)
}

/// Renders every `glyph_tiles()` tile with glyphs from `dir`. With `discover`,
/// fills each missing glyph range as it's found and records it.
fn render_glyph_tiles(label: &str, dir: &Path, discover: bool) -> GlyphRun {
    let style = specialized_style()
        .replace(
            &format!("{STYLE_SOURCE_BASE}/font/"),
            &format!("file://{}/", dir.display()),
        )
        .replace(STYLE_SOURCE_BASE, ORM_BASE);
    let tiles = glyph_tiles();
    let mut run = GlyphRun { rendered: tiles.len(), ..GlyphRun::default() };
    let mut renderer = None;
    for &(area, tile) in &tiles {
        match render_glyph_tile(&mut renderer, &style, area, tile, discover, &mut run) {
            Ok(true) => {}
            Ok(false) => run.failed += 1,
            Err(e) => {
                eprintln!("{label}: {e}");
                run.failed += 1;
            }
        }
    }
    run
}

/// Whether every `glyph_tiles()` tile renders once the missing ranges are filled.
/// The bundled-only control is reported, not gated, so the check keeps passing
/// if Turnout later bundles these scripts; it discovers every range each area's
/// labels need beyond the bundled ones.
fn glyphs_check() -> bool {
    let run = |label: &str, fill: bool| -> Option<GlyphRun> {
        let dir = glyphs_dir(label, fill).map_err(|e| eprintln!("{label}: {e}")).ok()?;
        let counts = render_glyph_tiles(label, &dir, !fill);
        let _ = std::fs::remove_dir_all(&dir);
        Some(counts)
    };
    let control = run("bundled", false);
    let filled = run("filled", true);
    let ok = filled.as_ref().is_some_and(|run| run.failed == 0);
    println!(
        "{}",
        serde_json::json!({
            "bundled": control.as_ref().map(GlyphRun::json),
            "filled": filled.as_ref().map(GlyphRun::json),
            "ok": ok,
        })
    );
    ok
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("workers") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let (Some(tiles), Some(Ok(workers))) = (args.first(), args.get(1).map(|n| n.parse()))
        else {
            eprintln!("usage: orm-bench workers TILES_FILE N [HOLD_SECS]");
            std::process::exit(2);
        };
        let hold = args.get(2).and_then(|s| s.parse().ok());
        if !workers::workers_bench(Path::new(tiles), workers, hold) {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("visibility") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let pixel_ratio = if args.iter().any(|a| a == "--2x") { 2.0 } else { 1.0 };
        let out = args.iter().find(|a| !a.starts_with("--")).map(PathBuf::from);
        if !visibility::visibility_check(out.as_deref(), pixel_ratio) {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("visibility-impact") {
        let out = PathBuf::from(std::env::args().nth(2).unwrap_or_else(|| ".".to_owned()));
        if !visibility_impact::visibility_impact(&out) {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("glyphs") {
        if !glyphs_check() {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("speed-units") {
        let out = std::env::args().nth(2).map(PathBuf::from);
        if !speed_units_check(out.as_deref()) {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("nimby-scale") {
        let out = std::env::args().nth(2).map(PathBuf::from);
        if !nimby_scale_check(out.as_deref()) {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("levels") {
        if !levels_check() {
            std::process::exit(1);
        }
        return;
    }

    let tiles: Vec<(u8, u32, u32)> = POINTS
        .iter()
        .map(|&(lat, lon, z)| {
            let (x, y) = tile_xy(lat, lon, z);
            (z, x, y)
        })
        .collect();

    // BENCH_LAYERS=<n> runs a single, long fixed-layer pass (for external CPU
    // sampling); otherwise sweep the layer counts.
    // BENCH_LAYERS mode reuses a single renderer for the whole run so shader
    // compilation happens once during warmup and the timed frames measure pure
    // steady-state rendering, like the app's long-lived per-style renderers.
    if let Ok(n) = std::env::var("BENCH_LAYERS").map(|s| s.parse::<usize>().unwrap_or(1)) {
        let secs: u64 = std::env::var("BENCH_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(12);
        let (style, actual) = style_with_layers(n);
        let mut renderer = tile_renderer();
        renderer.load_style_from_json_str(&style);

        for _ in 0..WARMUP_PASSES {
            for &(z, x, y) in &tiles {
                let _ = renderer.render_tile(z, x, y);
            }
        }

        let deadline = Instant::now() + std::time::Duration::from_secs(secs);
        let mut samples: Vec<f64> = Vec::new();
        let wall = Instant::now();
        while Instant::now() < deadline {
            for &(z, x, y) in &tiles {
                let t = Instant::now();
                if renderer.render_tile(z, x, y).is_ok() {
                    samples.push(t.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
        let wall_s = wall.elapsed().as_secs_f64();
        samples.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        let p50 = samples[samples.len() / 2];
        let tps = samples.len() as f64 / wall_s;

        // Correctness hash (untimed) over the rendered pixels.
        let mut hash = FNV_OFFSET;
        for &(z, x, y) in &tiles {
            if let Ok(img) = renderer.render_tile(z, x, y) {
                hash = fnv1a(hash, img.as_image().as_raw());
            }
        }
        println!(
            "{{\"layers\":{actual},\"tiles_per_sec\":{tps:.1},\"mean_ms\":{mean:.3},\"p50_ms\":{p50:.3},\"pixel_hash\":\"{hash:016x}\"}}"
        );
        return;
    }

    for n in [1usize, 5, 15, 40, 100, usize::MAX] {
        let (style, actual) = style_with_layers(n);
        let (tps, mean, p50) = bench_style(&style, &tiles);
        println!(
            "{{\"layers\":{actual},\"tiles_per_sec\":{tps:.1},\"mean_ms\":{mean:.3},\"p50_ms\":{p50:.3}}}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_xy_matches_slippy_reference_points() {
        // z0 has a single tile covering the world.
        assert_eq!(tile_xy(51.5, -0.1, 0), (0, 0));
        // z1 splits into a 2×2 grid; the equator/prime-meridian corner is (1, 1).
        assert_eq!(tile_xy(0.0, 0.0, 1), (1, 1));
        // Berlin at z12 (known OSM slippy coords).
        assert_eq!(tile_xy(52.52, 13.405, 12), (2200, 1343));
    }
}
