//! Shared geometry and coordinate utilities.

pub const EARTH_RADIUS: f64 = 6_378_137.0;

/// Web Mercator (EPSG:3857) X in meters for a longitude in degrees.
#[must_use]
pub fn merc_x(lon: f64) -> f64 {
    lon.to_radians() * EARTH_RADIUS
}

/// Web Mercator (EPSG:3857) Y in meters for a latitude in degrees.
#[must_use]
pub fn merc_y(lat: f64) -> f64 {
    (lat.to_radians() / 2.0 + std::f64::consts::FRAC_PI_4).tan().ln() * EARTH_RADIUS
}

/// Convert lat/lon (degrees) to Web Mercator (EPSG:3857) meters.
#[must_use]
pub fn latlon_to_mercator(lat: f64, lon: f64) -> (f64, f64) {
    (merc_x(lon), merc_y(lat))
}

/// TMS row for an XYZ `y` at zoom `z` (flips the y-axis). Used by the `MBTiles`
/// writers/readers. `z` must be `< 32`.
#[must_use]
pub fn tms_y(z: u8, y: u32) -> u32 {
    (1u32 << z) - 1 - y
}

/// Convert Web Mercator meters to lat/lon (degrees).
#[must_use]
pub fn mercator_to_latlon(x: f64, y: f64) -> (f64, f64) {
    let lat = (y / EARTH_RADIUS).sinh().atan().to_degrees();
    let lon = (x / EARTH_RADIUS).to_degrees();
    (lat, lon)
}

/// Convert slippy map tile `(z, x, y)` to WGS84 bounds `(west, south, east, north)`.
#[must_use]
pub fn tile_bounds(z: u32, x: u32, y: u32) -> (f64, f64, f64, f64) {
    let n = f64::from(1u32 << z);
    let west = f64::from(x) / n * 360.0 - 180.0;
    let east = (f64::from(x) + 1.0) / n * 360.0 - 180.0;
    let north = (std::f64::consts::PI * (1.0 - 2.0 * f64::from(y) / n))
        .sinh()
        .atan()
        .to_degrees();
    let south = (std::f64::consts::PI * (1.0 - 2.0 * (f64::from(y) + 1.0) / n))
        .sinh()
        .atan()
        .to_degrees();
    (west, south, east, north)
}

/// Project a lat/lon point to pixel coordinates within a specific tile.
/// Returns `(px, py)` where `(0,0)` is top-left and `(256,256)` is bottom-right.
#[must_use]
pub fn latlon_to_tile_pixel(lat: f64, lon: f64, z: u32, x: u32, y: u32) -> (f32, f32) {
    let n = f64::from(1u32 << z);
    let px = ((lon + 180.0) / 360.0 * n - f64::from(x)) * 256.0;
    let lat_rad = lat.to_radians();
    let py = ((1.0 - lat_rad.tan().asinh() / std::f64::consts::PI) / 2.0 * n - f64::from(y)) * 256.0;
    (px as f32, py as f32)
}

/// Find where a line segment (from `inside` toward `outside`) first crosses a rectangle.
/// Coordinates are generic (lat/lon, x/y, lon/lat — caller decides).
/// Returns the intersection point closest to the inside point, or None.
#[must_use]
pub fn segment_rect_intersect(
    in_x: f64, in_y: f64, out_x: f64, out_y: f64,
    min_x: f64, min_y: f64, max_x: f64, max_y: f64,
) -> Option<(f64, f64)> {
    let dx = out_x - in_x;
    let dy = out_y - in_y;
    let mut best_t = f64::MAX;
    let mut best_pt = (0.0, 0.0);

    // min_y edge
    if dy.abs() > 1e-12 {
        let t = (min_y - in_y) / dy;
        if t > 0.0 && t < best_t {
            let x = in_x + t * dx;
            if x >= min_x && x <= max_x { best_t = t; best_pt = (x, min_y); }
        }
    }
    // max_y edge
    if dy.abs() > 1e-12 {
        let t = (max_y - in_y) / dy;
        if t > 0.0 && t < best_t {
            let x = in_x + t * dx;
            if x >= min_x && x <= max_x { best_t = t; best_pt = (x, max_y); }
        }
    }
    // min_x edge
    if dx.abs() > 1e-12 {
        let t = (min_x - in_x) / dx;
        if t > 0.0 && t < best_t {
            let y = in_y + t * dy;
            if y >= min_y && y <= max_y { best_t = t; best_pt = (min_x, y); }
        }
    }
    // max_x edge
    if dx.abs() > 1e-12 {
        let t = (max_x - in_x) / dx;
        if t > 0.0 && t < best_t {
            let y = in_y + t * dy;
            if y >= min_y && y <= max_y { best_t = t; best_pt = (max_x, y); }
        }
    }

    if best_t < f64::MAX { Some(best_pt) } else { None }
}

/// Build an Apple Maps tile URL template.
#[must_use]
pub fn apple_tile_url(access_key: &str, version: &str, satellite: bool) -> String {
    if satellite {
        format!(
            "https://sat-cdn.apple-mapkit.com/tile?style=7&size=2&scale=1\
             &z={{z}}&x={{x}}&y={{y}}&v={version}&accessKey={access_key}"
        )
    } else {
        format!(
            "https://cdn.apple-mapkit.com/ti/tile?style=0&size=1&scale=1\
             &lang=en&poi=0&labels=0&tint=light&emphasis=standard\
             &z={{z}}&x={{x}}&y={{y}}&v={version}&accessKey={access_key}"
        )
    }
}

/// Convert lat/lon to slippy map tile coordinates at zoom level `z`.
#[must_use]
pub fn latlon_to_tile_xy(lat: f64, lon: f64, z: u8) -> (u32, u32) {
    let n = f64::from(1u32 << z);
    let x = ((lon + 180.0) / 360.0 * n).floor() as u32;
    let lat_rad = lat.to_radians();
    let y = ((1.0 - lat_rad.tan().asinh() / std::f64::consts::PI) / 2.0 * n).floor() as u32;
    let max = (1u32 << z) - 1;
    (x.min(max), y.min(max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tile_bounds_z0() {
        let (w, s, e, n) = tile_bounds(0, 0, 0);
        assert!((w - (-180.0)).abs() < 1e-6);
        assert!((e - 180.0).abs() < 1e-6);
        assert!(n > 85.0 && n < 86.0);
        assert!(s < -85.0 && s > -86.0);
    }

    #[test]
    fn test_tile_bounds_z1() {
        let (w, _s, e, _n) = tile_bounds(1, 0, 0);
        assert!((w - (-180.0)).abs() < 1e-6);
        assert!((e - 0.0).abs() < 1e-6);
        let (w2, _, e2, _) = tile_bounds(1, 1, 0);
        assert!((w2 - 0.0).abs() < 1e-6);
        assert!((e2 - 180.0).abs() < 1e-6);
    }

    #[test]
    fn test_tile_pixel_corners() {
        let (px, py) = latlon_to_tile_pixel(0.0, 0.0, 1, 1, 1);
        assert!((px - 0.0).abs() < 1.0);
        assert!((py - 0.0).abs() < 1.0);
    }

    #[test]
    fn test_latlon_to_tile_xy() {
        let (x, y) = latlon_to_tile_xy(0.0, 0.0, 0);
        assert_eq!((x, y), (0, 0));
        let (x, y) = latlon_to_tile_xy(0.0, 0.0, 1);
        assert_eq!((x, y), (1, 1));
        let (x, y) = latlon_to_tile_xy(51.5, -0.1, 10);
        assert_eq!((x, y), (511, 340));
    }

    #[test]
    fn test_tile_pixel_roundtrip() {
        let z = 10;
        let x = 512;
        let y = 340;
        let (w, s, e, n) = tile_bounds(z, x, y);
        let center_lon = (w + e) / 2.0;
        let center_lat = (s + n) / 2.0;
        let (px, py) = latlon_to_tile_pixel(center_lat, center_lon, z, x, y);
        assert!((px - 128.0).abs() < 1.0);
        assert!((py - 128.0).abs() < 1.0);
    }

    #[test]
    fn tile_x_clamps_at_antimeridian() {
        // lon = +180 maps to n (out of range) and must clamp to the last column;
        // lon = -180 is the first column. Both stay in [0, 2^z).
        for z in [0u8, 1, 8, 16] {
            let max = (1u32 << z) - 1;
            assert_eq!(latlon_to_tile_xy(0.0, 180.0, z).0, max, "+180 at z{z}");
            assert_eq!(latlon_to_tile_xy(0.0, -180.0, z).0, 0, "-180 at z{z}");
        }
    }

    #[test]
    fn tile_y_clamps_beyond_mercator_limit() {
        // Latitudes past the Web Mercator cut-off must clamp into range, not overflow.
        for z in [1u8, 8, 16] {
            let max = (1u32 << z) - 1;
            assert!(latlon_to_tile_xy(89.9, 0.0, z).1 <= max);
            assert!(latlon_to_tile_xy(-89.9, 0.0, z).1 <= max);
        }
    }

    #[test]
    fn tms_y_flip_inverts_row() {
        assert_eq!(tms_y(0, 0), 0);
        assert_eq!(tms_y(1, 0), 1);
        assert_eq!(tms_y(1, 1), 0);
        assert_eq!(tms_y(16, 0), 65_535);
        assert_eq!(tms_y(16, 65_535), 0);
    }

    #[test]
    fn tms_y_flip_is_its_own_inverse() {
        for z in [0u8, 1, 8, 16] {
            let rows = 1u32 << z;
            for y in [0, rows / 3, rows - 1] {
                assert_eq!(tms_y(z, tms_y(z, y)), y, "z={z} y={y}");
            }
        }
    }

    #[test]
    fn merc_helpers_match_latlon_to_mercator() {
        let (x, y) = latlon_to_mercator(51.5, -0.1);
        assert!((x - merc_x(-0.1)).abs() < 1e-9);
        assert!((y - merc_y(51.5)).abs() < 1e-9);
    }
}
