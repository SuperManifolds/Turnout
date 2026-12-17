//! Web Mercator projection in normalized world coordinates, the space the map
//! camera and tile cover work in. `(0, 0)` is the north-west corner of the world
//! and `(1, 1)` the south-east one.

use std::f64::consts::PI;

use crate::geo::{EARTH_RADIUS, merc_x, merc_y, mercator_to_latlon};

/// Logical width of the world at zoom 0, following `MapLibre` GL so zoom levels
/// keep the meaning they have on the ORM website and in saved views.
pub const WORLD_TILE_SIZE: f64 = 512.0;
/// Web Mercator latitude limit in degrees, where the world becomes square.
pub const MAX_LATITUDE: f64 = 85.051_128_779_806_59;

/// Circumference of the Mercator world in metres.
const WORLD_METRES: f64 = 2.0 * PI * EARTH_RADIUS;

/// A geographic position in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LngLat {
    pub lng: f64,
    pub lat: f64,
}

/// A point in normalized world coordinates. `x` may lie outside `0..1` on world
/// copies east or west of the primary one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldPoint {
    pub x: f64,
    pub y: f64,
}

/// A geographic bounding box in degrees, with `west <= east`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LngLatBounds {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

/// An axis-aligned rectangle in logical pixels, `(x, y)` being its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// Builds a rectangle from its four edges.
    #[must_use]
    pub fn from_edges(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        }
    }

    #[must_use]
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    #[must_use]
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    #[must_use]
    pub fn area(&self) -> f64 {
        self.w * self.h
    }

    /// The overlap of two rectangles, or `None` when it has no area.
    #[must_use]
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > left && bottom > top).then(|| Rect::from_edges(left, top, right, bottom))
    }
}

/// Projects a position to normalized world coordinates. Latitude is clamped to
/// [`MAX_LATITUDE`], so the poles map to the top and bottom edges.
#[must_use]
pub fn project(p: LngLat) -> WorldPoint {
    let lat = p.lat.clamp(-MAX_LATITUDE, MAX_LATITUDE);
    WorldPoint {
        x: 0.5 + merc_x(p.lng) / WORLD_METRES,
        y: 0.5 - merc_y(lat) / WORLD_METRES,
    }
}

/// Inverse of [`project`].
#[must_use]
pub fn unproject(w: WorldPoint) -> LngLat {
    let (lat, lng) = mercator_to_latlon((w.x - 0.5) * WORLD_METRES, (0.5 - w.y) * WORLD_METRES);
    LngLat { lng, lat }
}

/// Projects a bounding box, returning its north-west and south-east corners.
#[must_use]
pub fn project_bounds(b: LngLatBounds) -> (WorldPoint, WorldPoint) {
    let north_west = project(LngLat {
        lng: b.west,
        lat: b.north,
    });
    let south_east = project(LngLat {
        lng: b.east,
        lat: b.south,
    });
    (north_west, south_east)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::tile_bounds;

    const EPS: f64 = 1e-9;

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() < eps
    }

    #[test]
    fn origin_maps_to_world_centre() {
        let w = project(LngLat { lng: 0.0, lat: 0.0 });
        assert!(close(w.x, 0.5, EPS) && close(w.y, 0.5, EPS), "{w:?}");
    }

    #[test]
    fn round_trip_is_exact_to_1e9() {
        for lng in [-179.9, -120.5, -0.1, 0.0, 8.534, 90.0, 179.9] {
            for lat in [-85.0, -60.25, -1.0, 0.0, 52.033, 70.0, 85.0] {
                let back = unproject(project(LngLat { lng, lat }));
                assert!(close(back.lng, lng, EPS), "lng {lng} -> {}", back.lng);
                assert!(close(back.lat, lat, EPS), "lat {lat} -> {}", back.lat);
            }
        }
    }

    #[test]
    fn latitude_clamps_at_mercator_limit() {
        let top = project(LngLat {
            lng: 0.0,
            lat: 89.9,
        });
        let bottom = project(LngLat {
            lng: 0.0,
            lat: -90.0,
        });
        assert!(close(top.y, 0.0, EPS), "{top:?}");
        assert!(close(bottom.y, 1.0, EPS), "{bottom:?}");
        assert!(close(unproject(top).lat, MAX_LATITUDE, EPS));
    }

    #[test]
    fn agrees_with_geo_tile_bounds() {
        for (z, x, y) in [
            (0u32, 0u32, 0u32),
            (3, 5, 2),
            (10, 533, 337),
            (14, 8580, 5396),
        ] {
            let n = f64::from(1u32 << z);
            let (west, south, east, north) = tile_bounds(z, x, y);
            let (nw, se) = project_bounds(LngLatBounds {
                west,
                south,
                east,
                north,
            });
            assert!(close(nw.x, f64::from(x) / n, EPS), "west z{z}");
            assert!(close(nw.y, f64::from(y) / n, EPS), "north z{z}");
            assert!(close(se.x, f64::from(x + 1) / n, EPS), "east z{z}");
            assert!(close(se.y, f64::from(y + 1) / n, EPS), "south z{z}");
        }
    }

    #[test]
    fn intersection_needs_positive_area() {
        let a = Rect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        let touching = Rect {
            x: 10.0,
            y: 0.0,
            w: 5.0,
            h: 10.0,
        };
        let overlapping = Rect {
            x: 5.0,
            y: 5.0,
            w: 10.0,
            h: 10.0,
        };
        assert_eq!(a.intersection(&touching), None);
        assert_eq!(
            a.intersection(&overlapping),
            Some(Rect {
                x: 5.0,
                y: 5.0,
                w: 5.0,
                h: 5.0
            })
        );
    }
}
