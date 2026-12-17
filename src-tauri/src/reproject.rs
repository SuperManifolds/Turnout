//! Warps WMS images onto Web Mercator tiles, for servers that don't offer EPSG:3857.
//! Maa-amet's orthophoto WMS, for one, serves only the Estonian grid (EPSG:3301).
//!
//! A tile is requested as the box in the server's projection that covers it, then
//! warped onto the tile. A grid of tile points is projected exactly and the pixels
//! between them are interpolated, which stays well under a pixel off at tile scale
//! because map projections are smooth.

use image::{Rgba, RgbaImage};
use proj4rs::adaptors::transform_xy;
use proj4rs::Proj;
use turnout_core::geo::{tile_bounds, EARTH_RADIUS};

/// Output tile edge in pixels, matching the Web Mercator WMS request.
pub(crate) const TILE_PX: u32 = 256;
/// Grid cells per tile edge; the corners of each cell are projected exactly.
const GRID: u32 = 16;
/// Long edge of the image requested in the server's projection: twice the tile,
/// so warping doesn't soften the image.
const SOURCE_LONG_EDGE: u32 = 512;
/// Extra border around the covering box, as a fraction of its size, so pixels on
/// the tile's edge interpolate from inside the image.
const BBOX_MARGIN: f64 = 1.0 / 64.0;
/// EPSG codes of Web Mercator, including the deprecated and ESRI aliases servers
/// still advertise.
const WEB_MERCATOR_CODES: &[u32] = &[3857, 900_913, 3785, 102_100, 102_113];
const WGS84: &str = "+proj=longlat +datum=WGS84 +no_defs";

/// The EPSG code in a WMS `SRS`/`CRS` value (`EPSG:3301`, `urn:ogc:def:crs:EPSG::3301`).
pub(crate) fn epsg_code(crs: &str) -> Option<u32> {
    let (authority, code) = crs.trim().rsplit_once(':')?;
    authority
        .to_ascii_uppercase()
        .contains("EPSG")
        .then(|| code.parse().ok())
        .flatten()
}

pub(crate) fn is_web_mercator(crs: &str) -> bool {
    epsg_code(crs).is_some_and(|code| WEB_MERCATOR_CODES.contains(&code))
}

/// A projection Turnout can warp tiles into.
pub(crate) struct TileProjection {
    wgs84: Proj,
    target: Proj,
}

impl TileProjection {
    /// The projection named by a WMS `SRS`/`CRS`, or `None` when it isn't an EPSG
    /// code with a known definition.
    pub(crate) fn for_crs(crs: &str) -> Option<Self> {
        let code = u16::try_from(epsg_code(crs)?).ok()?;
        Some(Self {
            wgs84: Proj::from_proj_string(WGS84).ok()?,
            target: Proj::from_epsg_code(code).ok()?,
        })
    }

    /// A longitude and latitude in degrees, in the target projection's units
    /// (degrees for a geographic one).
    pub(crate) fn project(&self, lon: f64, lat: f64) -> Option<(f64, f64)> {
        let (x, y) = transform_xy(
            &self.wgs84,
            &self.target,
            lon.to_radians(),
            lat.to_radians(),
        )
        .ok()?;
        Some(if self.target.is_latlong() {
            (x.to_degrees(), y.to_degrees())
        } else {
            (x, y)
        })
    }

    /// How to fetch and warp tile `z`/`x`/`y`, or `None` when a point of it falls
    /// outside the projection.
    pub(crate) fn plan(&self, z: u32, x: u32, y: u32) -> Option<WarpPlan> {
        let (west, south, east, north) = tile_bounds(z, x, y);
        let merc = |lon: f64, lat: f64| (lon.to_radians() * EARTH_RADIUS, lat_to_merc(lat));
        let ((min_x, max_y), (max_x, min_y)) = (merc(west, north), merc(east, south));
        let points = (0..=GRID)
            .flat_map(|row| (0..=GRID).map(move |col| (col, row)))
            .map(|(col, row)| {
                let mx = min_x + (max_x - min_x) * f64::from(col) / f64::from(GRID);
                let my = max_y - (max_y - min_y) * f64::from(row) / f64::from(GRID);
                self.project(
                    (mx / EARTH_RADIUS).to_degrees(),
                    (my / EARTH_RADIUS).sinh().atan().to_degrees(),
                )
            })
            .collect::<Option<Vec<_>>>()?;
        Some(WarpPlan::new(points))
    }
}

fn lat_to_merc(lat: f64) -> f64 {
    (lat.to_radians() / 2.0 + std::f64::consts::FRAC_PI_4)
        .tan()
        .ln()
        * EARTH_RADIUS
}

/// One tile's warp: its grid points in the server's projection, the box that
/// covers them and the image size to request for it.
pub(crate) struct WarpPlan {
    points: Vec<(f64, f64)>,
    /// `min_x, min_y, max_x, max_y` in the server's projection.
    pub(crate) bbox: [f64; 4],
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl WarpPlan {
    fn new(points: Vec<(f64, f64)>) -> Self {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for &(px, py) in &points {
            (min_x, min_y, max_x, max_y) =
                (min_x.min(px), min_y.min(py), max_x.max(px), max_y.max(py));
        }
        let (mx, my) = ((max_x - min_x) * BBOX_MARGIN, (max_y - min_y) * BBOX_MARGIN);
        let bbox = [min_x - mx, min_y - my, max_x + mx, max_y + my];
        let (w, h) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
        let long = f64::from(SOURCE_LONG_EDGE);
        let (width, height) = if w >= h {
            (long, long * h / w)
        } else {
            (long * w / h, long)
        };
        Self {
            points,
            bbox,
            width: to_px(width),
            height: to_px(height),
        }
    }

    /// The tile cut from `source`, the image the server returned for [`Self::bbox`].
    /// Pixels that map outside it are transparent.
    pub(crate) fn warp(&self, source: &RgbaImage) -> RgbaImage {
        let [min_x, min_y, max_x, max_y] = self.bbox;
        let (sw, sh) = (f64::from(source.width()), f64::from(source.height()));
        let cell = f64::from(TILE_PX) / f64::from(GRID);
        RgbaImage::from_fn(TILE_PX, TILE_PX, |px, py| {
            // Pixel centres, as grid cell coordinates.
            let (gx, gy) = ((f64::from(px) + 0.5) / cell, (f64::from(py) + 0.5) / cell);
            let (sx, sy) = self.interpolate(gx, gy);
            let u = (sx - min_x) / (max_x - min_x) * sw - 0.5;
            let v = (max_y - sy) / (max_y - min_y) * sh - 0.5;
            sample(source, u, v)
        })
    }

    /// The server-projection point at grid coordinates `gx`, `gy`, interpolated
    /// between the four projected corners of its cell.
    fn interpolate(&self, gx: f64, gy: f64) -> (f64, f64) {
        let last = f64::from(GRID - 1);
        let (cx, cy) = (gx.floor().clamp(0.0, last), gy.floor().clamp(0.0, last));
        let (fx, fy) = (gx - cx, gy - cy);
        let stride = GRID as usize + 1;
        let at = |col: f64, row: f64| self.points[row as usize * stride + col as usize];
        let (a, b, c, d) = (
            at(cx, cy),
            at(cx + 1.0, cy),
            at(cx, cy + 1.0),
            at(cx + 1.0, cy + 1.0),
        );
        let lerp = |p: f64, q: f64, t: f64| p + (q - p) * t;
        (
            lerp(lerp(a.0, b.0, fx), lerp(c.0, d.0, fx), fy),
            lerp(lerp(a.1, b.1, fx), lerp(c.1, d.1, fx), fy),
        )
    }
}

fn to_px(v: f64) -> u32 {
    v.round().max(1.0) as u32
}

/// Bilinear sample of `image` at pixel coordinates `u`, `v`, weighting by alpha so
/// transparent neighbours don't darken an edge. Outside the image is transparent.
fn sample(image: &RgbaImage, u: f64, v: f64) -> Rgba<u8> {
    let (x0, y0) = (u.floor(), v.floor());
    let (fx, fy) = (u - x0, v - y0);
    let mut sum = [0.0f64; 4];
    for (dx, dy, weight) in [
        (0.0, 0.0, (1.0 - fx) * (1.0 - fy)),
        (1.0, 0.0, fx * (1.0 - fy)),
        (0.0, 1.0, (1.0 - fx) * fy),
        (1.0, 1.0, fx * fy),
    ] {
        let Some(pixel) = pixel_at(image, x0 + dx, y0 + dy) else {
            continue;
        };
        let alpha = f64::from(pixel[3]) * weight;
        for (channel, value) in sum.iter_mut().zip(pixel.0).take(3) {
            *channel += f64::from(value) * alpha;
        }
        sum[3] += alpha;
    }
    if sum[3] <= 0.0 {
        return Rgba([0, 0, 0, 0]);
    }
    Rgba([
        to_channel(sum[0] / sum[3]),
        to_channel(sum[1] / sum[3]),
        to_channel(sum[2] / sum[3]),
        to_channel(sum[3]),
    ])
}

fn pixel_at(image: &RgbaImage, x: f64, y: f64) -> Option<Rgba<u8>> {
    let inside =
        x >= 0.0 && y >= 0.0 && x < f64::from(image.width()) && y < f64::from(image.height());
    inside.then(|| *image.get_pixel(x as u32, y as u32))
}

fn to_channel(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L-EST97's projection origin (24°E, 57.5175539°N) lies at its false easting
    /// and northing.
    #[test]
    fn projects_the_estonian_grid_origin_to_its_false_origin() {
        let lest = TileProjection::for_crs("EPSG:3301").expect("EPSG:3301 is defined");
        let (e, n) = lest
            .project(24.0, 57.517_553_930_555_6)
            .expect("inside the projection");
        assert!(
            (e - 500_000.0).abs() < 1.0 && (n - 6_375_000.0).abs() < 1.0,
            "{e} {n}"
        );
    }

    #[test]
    fn reads_epsg_codes_and_web_mercator_aliases() {
        assert_eq!(epsg_code("EPSG:3301"), Some(3301));
        assert_eq!(epsg_code("urn:ogc:def:crs:EPSG::3301"), Some(3301));
        assert_eq!(epsg_code("CRS:84"), None);
        assert!(is_web_mercator("EPSG:900913") && is_web_mercator("epsg:3857"));
        assert!(!is_web_mercator("EPSG:3301"));
        assert!(
            TileProjection::for_crs("EPSG:900913").is_none(),
            "past u16, handled as Mercator instead"
        );
    }

    /// Central Tallinn at z15 in EPSG:3301: the box covers the tile, and a marker at
    /// the box's centre lands at the tile's centre.
    #[test]
    fn warps_a_marker_to_where_it_belongs() {
        let plan = TileProjection::for_crs("EPSG:3301")
            .expect("defined")
            .plan(15, 18637, 9617)
            .expect("plan");
        let [min_x, min_y, max_x, max_y] = plan.bbox;
        assert!(
            min_x > 400_000.0 && max_x < 700_000.0 && min_y > 6_500_000.0 && max_y < 6_700_000.0,
            "{:?}",
            plan.bbox
        );
        assert_eq!(plan.width.max(plan.height), SOURCE_LONG_EDGE);

        let mut source = RgbaImage::from_pixel(plan.width, plan.height, Rgba([0, 128, 0, 255]));
        let (cx, cy) = (plan.width / 2, plan.height / 2);
        for x in cx - 2..=cx + 2 {
            for y in cy - 2..=cy + 2 {
                source.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }
        let tile = plan.warp(&source);
        assert!(
            tile.pixels().all(|p| p[3] == 255),
            "the box covers the whole tile"
        );
        let red: Vec<(u32, u32)> = tile
            .enumerate_pixels()
            .filter(|(_, _, p)| p[0] > 200 && p[1] < 60)
            .map(|(x, y, _)| (x, y))
            .collect();
        assert_ne!(red, [] as [(u32, u32); 0]);
        let mid = f64::from(TILE_PX) / 2.0;
        assert!(red.iter().all(|&(x, y)| (f64::from(x) - mid).abs() < 6.0 && (f64::from(y) - mid).abs() < 6.0), "{red:?}");
    }

    #[test]
    fn samples_outside_the_image_as_transparent() {
        let image = RgbaImage::from_pixel(4, 4, Rgba([10, 20, 30, 255]));
        assert_eq!(sample(&image, 1.0, 1.0), Rgba([10, 20, 30, 255]));
        assert_eq!(sample(&image, -5.0, 1.0)[3], 0);
    }
}
