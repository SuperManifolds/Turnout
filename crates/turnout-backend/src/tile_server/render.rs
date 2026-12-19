//! Tile rasterization: composite the visible file layers' parsed geometry and
//! ground overlays and raster tiles into a single PNG with `tiny-skia`.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};
use turnout_core::geo::{latlon_to_tile_pixel, tile_bounds};
use turnout_core::kml::{Geometry, OverlayData, Style};

use crate::server_core::UnpoisonExt;

use super::{DecodedImage, RuntimeData, TILE_SIZE, TileState};

const DEFAULT_LINE_COLOR: [u8; 4] = [255, 100, 0, 200];
const DEFAULT_LINE_WIDTH: f32 = 2.0;
const DEFAULT_FILL_COLOR: [u8; 4] = [255, 100, 0, 80];
const POINT_RADIUS: f32 = 5.0;
const POINT_COLOR: [u8; 4] = [255, 60, 0, 220];
const MIN_OVERLAY_PIXEL_SIZE: f32 = 0.01;
const ROTATION_EPSILON: f64 = 0.001;
const MAX_RENDER_DEPTH: usize = 10;

/// The geographic bounds and identity of the tile being rendered, with a helper to
/// project a lat/lon into tile-local pixel coordinates.
struct TileCtx {
    z: u32,
    x: u32,
    y: u32,
    w: f64,
    s: f64,
    e: f64,
    n: f64,
}

impl TileCtx {
    fn new(z: u32, x: u32, y: u32) -> Self {
        let (w, s, e, n) = tile_bounds(z, x, y);
        Self { z, x, y, w, s, e, n }
    }

    fn pixel(&self, lat: f64, lon: f64) -> (f32, f32) {
        latlon_to_tile_pixel(lat, lon, self.z, self.x, self.y)
    }
}

/// The in-progress composite. Each layer can be dropped as soon as it's drawn.
pub(super) struct Composite {
    pixmap: Pixmap,
    ctx: TileCtx,
}

impl Composite {
    pub(super) fn new(z: u8, x: u32, y: u32) -> Self {
        Self {
            pixmap: Pixmap::new(TILE_SIZE, TILE_SIZE).expect("256x256 pixmap"),
            ctx: TileCtx::new(z.into(), x, y),
        }
    }

    pub(super) fn draw_file(&mut self, state: &TileState, id: u32, opacity: f32) {
        let runtime = state.runtime.read().unpoison();
        if let Some(RuntimeData::File {
            data,
            images,
            bounds,
        }) = runtime.get(&id)
        {
            render_ground_overlays(&mut self.pixmap, images, opacity, &self.ctx);
            render_geometry(&mut self.pixmap, data, bounds, opacity, &self.ctx);
        }
    }

    pub(super) fn draw_raster(&mut self, tile: &Pixmap, opacity: f32) {
        let paint = PixmapPaint {
            opacity,
            ..PixmapPaint::default()
        };
        self.pixmap
            .draw_pixmap(0, 0, tile.as_ref(), &paint, Transform::identity(), None);
    }

    pub(super) fn into_png(self) -> Vec<u8> {
        let mut png = self.pixmap.encode_png().unwrap_or_default();
        // The encoder grows its buffer by doubling, a cached tile keeps only its bytes.
        png.shrink_to_fit();
        png
    }
}

fn render_ground_overlays(
    pixmap: &mut Pixmap,
    images: &[DecodedImage],
    opacity: f32,
    ctx: &TileCtx,
) {
    let paint = PixmapPaint {
        opacity,
        quality: tiny_skia::FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };

    for ov in images {
        let (west, south, east, north) = ov.footprint;
        if east < ctx.w || west > ctx.e || north < ctx.s || south > ctx.n {
            continue;
        }

        let (px_left, py_top) = ctx.pixel(ov.north, ov.west);
        let (px_right, py_bottom) = ctx.pixel(ov.south, ov.east);

        let dest_w = px_right - px_left;
        let dest_h = py_bottom - py_top;
        if dest_w.abs() < MIN_OVERLAY_PIXEL_SIZE || dest_h.abs() < MIN_OVERLAY_PIXEL_SIZE {
            continue;
        }

        let sx = dest_w / ov.pixmap.width() as f32;
        let sy = dest_h / ov.pixmap.height() as f32;

        let transform = if ov.rotation.abs() > ROTATION_EPSILON {
            let cx = (px_left + px_right) / 2.0;
            let cy = (py_top + py_bottom) / 2.0;
            Transform::from_translate(cx, cy)
                .pre_concat(Transform::from_rotate(-ov.rotation as f32))
                .pre_concat(Transform::from_translate(-cx, -cy))
                .pre_concat(Transform::from_translate(px_left, py_top))
                .pre_concat(Transform::from_scale(sx, sy))
        } else {
            Transform::from_translate(px_left, py_top).pre_concat(Transform::from_scale(sx, sy))
        };

        pixmap.draw_pixmap(0, 0, ov.pixmap.as_ref(), &paint, transform, None);
    }
}

fn apply_opacity(rgba: [u8; 4], opacity: f32) -> [u8; 4] {
    [rgba[0], rgba[1], rgba[2], (f32::from(rgba[3]) * opacity).clamp(0.0, 255.0) as u8]
}

fn render_geometry(
    pixmap: &mut Pixmap,
    data: &OverlayData,
    bounds: &[[f64; 4]],
    opacity: f32,
    ctx: &TileCtx,
) {
    let margin = (ctx.e - ctx.w) * 0.1;
    let expanded = TileCtx {
        w: ctx.w - margin,
        s: ctx.s - margin,
        e: ctx.e + margin,
        n: ctx.n + margin,
        ..*ctx
    };

    for (pm, &[w, s, e, n]) in data.placemarks.iter().zip(bounds) {
        if e < expanded.w || w > expanded.e || n < expanded.s || s > expanded.n {
            continue;
        }
        let style = data.resolve_style(pm);
        render_single_geometry(pixmap, &pm.geometry, opacity, &expanded, &style);
    }
}

fn render_single_geometry(
    pixmap: &mut Pixmap,
    geom: &Geometry,
    opacity: f32,
    ctx: &TileCtx,
    style: &Style,
) {
    render_geometry_depth(pixmap, geom, opacity, ctx, style, 0);
}

fn render_geometry_depth(
    pixmap: &mut Pixmap,
    geom: &Geometry,
    opacity: f32,
    ctx: &TileCtx,
    style: &Style,
    depth: usize,
) {
    if depth > MAX_RENDER_DEPTH { return; }
    match geom {
        Geometry::Point { lon, lat } => {
            if *lon >= ctx.w && *lon <= ctx.e && *lat >= ctx.s && *lat <= ctx.n {
                render_point(pixmap, *lat, *lon, opacity, ctx, style);
            }
        }
        Geometry::LineString { coords } => {
            if coords_intersect(coords, ctx.w, ctx.s, ctx.e, ctx.n) {
                render_linestring(pixmap, coords, opacity, ctx, style);
            }
        }
        Geometry::Polygon { outer, inner } => {
            // The tile can be entirely inside a ring. Let the even-odd fill
            // handle containment, including interior rings and partial holes.
            render_polygon(pixmap, outer, inner, opacity, ctx, style);
        }
        Geometry::Multi(geoms) => {
            for g in geoms {
                render_geometry_depth(pixmap, g, opacity, ctx, style, depth + 1);
            }
        }
    }
}

fn coords_intersect(coords: &[(f64, f64)], w: f64, s: f64, e: f64, n: f64) -> bool {
    if coords.iter().any(|(lon, lat)| *lon >= w && *lon <= e && *lat >= s && *lat <= n) {
        return true;
    }
    coords.windows(2).any(|seg| {
        turnout_core::geo::segment_rect_intersect(
            seg[0].0, seg[0].1, seg[1].0, seg[1].1, w, s, e, n,
        ).is_some()
    })
}

fn render_point(pixmap: &mut Pixmap, lat: f64, lon: f64, opacity: f32, ctx: &TileCtx, style: &Style) {
    let (px, py) = ctx.pixel(lat, lon);

    let rgba = apply_opacity(style.line_color.unwrap_or(POINT_COLOR), opacity);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    paint.anti_alias = true;

    let mut pb = PathBuilder::new();
    pb.push_circle(px, py, POINT_RADIUS);
    if let Some(path) = pb.finish() {
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn render_linestring(
    pixmap: &mut Pixmap,
    coords: &[(f64, f64)],
    opacity: f32,
    ctx: &TileCtx,
    style: &Style,
) {
    if coords.len() < 2 {
        return;
    }

    let mut pb = PathBuilder::new();
    let (px, py) = ctx.pixel(coords[0].1, coords[0].0);
    pb.move_to(px, py);
    for &(lon, lat) in &coords[1..] {
        let (px, py) = ctx.pixel(lat, lon);
        pb.line_to(px, py);
    }

    let Some(path) = pb.finish() else { return };

    let rgba = apply_opacity(style.line_color.unwrap_or(DEFAULT_LINE_COLOR), opacity);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    paint.anti_alias = true;

    let stroke = Stroke {
        width: style.line_width.unwrap_or(DEFAULT_LINE_WIDTH),
        ..Stroke::default()
    };

    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn render_polygon(
    pixmap: &mut Pixmap,
    outer: &[(f64, f64)],
    inner: &[Vec<(f64, f64)>],
    opacity: f32,
    ctx: &TileCtx,
    style: &Style,
) {
    if outer.len() < 3 {
        return;
    }

    let mut pb = PathBuilder::new();
    let (px, py) = ctx.pixel(outer[0].1, outer[0].0);
    pb.move_to(px, py);
    for &(lon, lat) in &outer[1..] {
        let (px, py) = ctx.pixel(lat, lon);
        pb.line_to(px, py);
    }
    pb.close();

    for ring in inner {
        if ring.len() < 3 {
            continue;
        }
        let (px, py) = ctx.pixel(ring[0].1, ring[0].0);
        pb.move_to(px, py);
        for &(lon, lat) in &ring[1..] {
            let (px, py) = ctx.pixel(lat, lon);
            pb.line_to(px, py);
        }
        pb.close();
    }

    let Some(path) = pb.finish() else { return };

    let should_fill = style.poly_fill.unwrap_or(true);
    let should_outline = style.poly_outline.unwrap_or(true);

    if should_fill {
        let rgba = apply_opacity(style.fill_color.unwrap_or(DEFAULT_FILL_COLOR), opacity);
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::EvenOdd, Transform::identity(), None);
    }

    if should_outline {
        let rgba = apply_opacity(style.line_color.unwrap_or(DEFAULT_LINE_COLOR), opacity);
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        paint.anti_alias = true;

        let stroke = Stroke {
            width: style.line_width.unwrap_or(DEFAULT_LINE_WIDTH),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use turnout_core::kml::{GroundOverlay, OverlayData};

    const DEPOT_NORTH: f64 = 51.633_150_5;
    /// A point past the north edge of the depot plan's `LatLonBox` that the plan,
    /// turned a quarter turn, still covers.
    const NORTH_OF_BOX: (f64, f64) = (51.634_2, -0.178_7);
    const TILE_ZOOM: u8 = 18;

    /// The Totteridge depot plan: an 1800x767 image turned -91.38 degrees, so it
    /// runs north to south across a box that is wider than it is tall.
    fn depot_plan() -> OverlayData {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(1800, 767, image::Rgba([40, 40, 40, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode test PNG");
        OverlayData {
            ground_overlays: vec![GroundOverlay {
                name: None,
                href: "plan.png".to_owned(),
                north: DEPOT_NORTH,
                south: 51.631_078_7,
                east: -0.174_794_3,
                west: -0.182_574_8,
                rotation: -91.38,
            }],
            images: HashMap::from([("plan.png".to_owned(), png)]),
            ..OverlayData::default()
        }
    }

    #[test]
    fn tracing_cache_leaves_transparent_pixels_zero_and_premultiplies_edges() {
        let mut plan = depot_plan();
        let mut image = image::RgbaImage::from_pixel(4096, 2, image::Rgba([255, 255, 255, 0]));
        image.put_pixel(4095, 1, image::Rgba([200, 100, 50, 128]));
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode test PNG");
        plan.images.insert("plan.png".to_owned(), png);

        let decoded = super::super::decode_images(&plan);
        let bytes = decoded[0].pixmap.data();
        let (blank, edge) = bytes.split_at(bytes.len() - 4);
        assert!(blank.iter().all(|&byte| byte == 0));
        assert_eq!(edge, &[100, 50, 25, 128]);
    }

    #[test]
    fn rotated_overlay_draws_past_its_latlonbox() {
        let (x, y) = turnout_core::geo::latlon_to_tile_xy(NORTH_OF_BOX.0, NORTH_OF_BOX.1, TILE_ZOOM);
        let ctx = TileCtx::new(TILE_ZOOM.into(), x, y);
        assert!(ctx.s > DEPOT_NORTH, "the tile must lie wholly north of the LatLonBox");

        let mut pixmap = Pixmap::new(TILE_SIZE, TILE_SIZE).expect("tile pixmap");
        render_ground_overlays(&mut pixmap, &super::super::decode_images(&depot_plan()), 1.0, &ctx);

        let drawn = pixmap.pixels().iter().filter(|p| p.alpha() > 0).count();
        assert!(drawn > 0, "the rotated plan covers this tile but nothing was drawn");
    }
}
