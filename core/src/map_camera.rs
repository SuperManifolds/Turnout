//! Continuous camera for the map preview: a centre in normalized world
//! coordinates and a fractional zoom, with screen conversions, panning, zooming
//! around a point, fitting bounds and animation.

use std::time::{Duration, Instant};

use crate::web_mercator::{LngLatBounds, WORLD_TILE_SIZE, WorldPoint, project_bounds};

/// Exponent of the ease-out curve used for animated camera moves.
const EASE_OUT_POWER: i32 = 3;

/// What the map shows: the world point at the viewport centre and the zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub center: WorldPoint,
    pub zoom: f64,
}

/// Size of the map area in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
}

/// Inclusive zoom range the camera stays within.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomLimits {
    pub min: f64,
    pub max: f64,
}

impl Camera {
    /// Width of the whole world in logical pixels at this zoom.
    #[must_use]
    pub fn world_size(&self) -> f64 {
        WORLD_TILE_SIZE * self.zoom.exp2()
    }

    /// The world point under the screen position `(x, y)`.
    #[must_use]
    pub fn screen_to_world(&self, vp: Viewport, x: f64, y: f64) -> WorldPoint {
        let size = self.world_size();
        WorldPoint {
            x: self.center.x + (x - vp.width / 2.0) / size,
            y: self.center.y + (y - vp.height / 2.0) / size,
        }
    }

    /// The screen position of the world point `w`.
    #[must_use]
    pub fn world_to_screen(&self, vp: Viewport, w: WorldPoint) -> (f64, f64) {
        let size = self.world_size();
        (
            (w.x - self.center.x) * size + vp.width / 2.0,
            (w.y - self.center.y) * size + vp.height / 2.0,
        )
    }

    /// Moves the map content by `(dx, dy)` logical pixels, as a drag does.
    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        let size = self.world_size();
        self.center = wrap_center(WorldPoint {
            x: self.center.x - dx / size,
            y: self.center.y - dy / size,
        });
    }

    /// Changes the zoom by `delta` levels while the world point under `anchor`
    /// stays under it.
    pub fn zoom_around(
        &mut self,
        vp: Viewport,
        delta: f64,
        anchor: (f64, f64),
        limits: ZoomLimits,
    ) {
        let fixed = self.screen_to_world(vp, anchor.0, anchor.1);
        self.zoom = (self.zoom + delta).clamp(limits.min, limits.max);
        let size = self.world_size();
        self.center = WorldPoint {
            x: fixed.x - (anchor.0 - vp.width / 2.0) / size,
            y: fixed.y - (anchor.1 - vp.height / 2.0) / size,
        };
    }

    /// The camera that shows `bounds` as large as possible with `padding`
    /// logical pixels free on every side.
    #[must_use]
    pub fn fit(bounds: LngLatBounds, vp: Viewport, padding: f64, limits: ZoomLimits) -> Camera {
        let (north_west, south_east) = project_bounds(bounds);
        let span_x = (south_east.x - north_west.x) * WORLD_TILE_SIZE;
        let span_y = (south_east.y - north_west.y) * WORLD_TILE_SIZE;
        let room_x = (vp.width - 2.0 * padding).max(1.0);
        let room_y = (vp.height - 2.0 * padding).max(1.0);
        let scale = (room_x / span_x).min(room_y / span_y);
        let zoom = if scale.is_finite() {
            scale.log2()
        } else {
            limits.max
        };
        let mut camera = Camera {
            center: WorldPoint {
                x: (north_west.x + south_east.x) / 2.0,
                y: (north_west.y + south_east.y) / 2.0,
            },
            zoom,
        };
        camera.clamp(limits);
        camera
    }

    /// Keeps the zoom within `limits`, the centre's `y` within the world and its
    /// `x` on the primary world copy.
    pub fn clamp(&mut self, limits: ZoomLimits) {
        self.zoom = self.zoom.clamp(limits.min, limits.max);
        self.center = wrap_center(self.center);
    }
}

/// Wraps `x` onto the primary world copy and clamps `y` to the world.
fn wrap_center(p: WorldPoint) -> WorldPoint {
    WorldPoint {
        x: p.x.rem_euclid(1.0),
        y: p.y.clamp(0.0, 1.0),
    }
}

/// An animated move between two cameras.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraAnimation {
    pub from: Camera,
    pub to: Camera,
    pub start: Instant,
    pub duration: Duration,
}

impl CameraAnimation {
    /// The camera at `now`, and whether the animation has finished. The zoom
    /// moves linearly and the centre eases out along the shorter way around the
    /// world.
    #[must_use]
    pub fn sample(&self, now: Instant) -> (Camera, bool) {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= self.duration {
            return (self.to, true);
        }
        let t = elapsed.as_secs_f64() / self.duration.as_secs_f64();
        let eased = 1.0 - (1.0 - t).powi(EASE_OUT_POWER);
        let dx = shortest_wrap(self.to.center.x - self.from.center.x);
        let dy = self.to.center.y - self.from.center.y;
        let camera = Camera {
            center: wrap_center(WorldPoint {
                x: self.from.center.x + dx * eased,
                y: self.from.center.y + dy * eased,
            }),
            zoom: self.from.zoom + (self.to.zoom - self.from.zoom) * t,
        };
        (camera, false)
    }
}

/// The equivalent of a world-space `x` difference in `-0.5..=0.5`.
fn shortest_wrap(dx: f64) -> f64 {
    let wrapped = dx.rem_euclid(1.0);
    if wrapped > 0.5 {
        wrapped - 1.0
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_mercator::{LngLat, project};

    const LIMITS: ZoomLimits = ZoomLimits {
        min: 1.0,
        max: 21.0,
    };
    const VP: Viewport = Viewport {
        width: 1512.0,
        height: 982.0,
    };

    /// Small deterministic generator so the property loops need no dependency.
    struct SplitMix(u64);

    impl SplitMix {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            (z >> 11) as f64 / (1u64 << 53) as f64
        }

        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.next()
        }
    }

    fn wrapped_distance(a: f64, b: f64) -> f64 {
        shortest_wrap(a - b).abs()
    }

    #[test]
    fn zoom_around_keeps_anchor_fixed() {
        let mut rng = SplitMix(7);
        for _ in 0..2000 {
            let mut cam = Camera {
                center: WorldPoint {
                    x: rng.range(0.1, 0.9),
                    y: rng.range(0.1, 0.9),
                },
                zoom: rng.range(2.0, 18.0),
            };
            let anchor = (rng.range(0.0, VP.width), rng.range(0.0, VP.height));
            let before = cam.screen_to_world(VP, anchor.0, anchor.1);
            cam.zoom_around(VP, rng.range(-2.0, 2.0), anchor, LIMITS);
            let after = cam.screen_to_world(VP, anchor.0, anchor.1);
            assert!((before.x - after.x).abs() < 1e-9, "{before:?} {after:?}");
            assert!((before.y - after.y).abs() < 1e-9, "{before:?} {after:?}");
        }
    }

    #[test]
    fn zoom_around_respects_limits() {
        let mut cam = Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom: 20.5,
        };
        cam.zoom_around(VP, 3.0, (10.0, 10.0), LIMITS);
        assert_eq!(cam.zoom, LIMITS.max);
        cam.zoom_around(VP, -40.0, (10.0, 10.0), LIMITS);
        assert_eq!(cam.zoom, LIMITS.min);
    }

    #[test]
    fn pan_then_reverse_pan_is_identity() {
        let mut rng = SplitMix(11);
        for _ in 0..2000 {
            let start = Camera {
                center: WorldPoint {
                    x: rng.range(0.0, 1.0),
                    y: rng.range(0.3, 0.7),
                },
                zoom: rng.range(3.0, 18.0),
            };
            let (dx, dy) = (rng.range(-500.0, 500.0), rng.range(-200.0, 200.0));
            let mut cam = start;
            cam.pan_by(dx, dy);
            cam.pan_by(-dx, -dy);
            assert!(
                wrapped_distance(cam.center.x, start.center.x) < 1e-12,
                "{cam:?} {start:?}"
            );
            assert!(
                (cam.center.y - start.center.y).abs() < 1e-12,
                "{cam:?} {start:?}"
            );
            assert_eq!(cam.zoom, start.zoom);
        }
    }

    #[test]
    fn pan_moves_content_with_the_drag() {
        let mut cam = Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom: 10.0,
        };
        let point = cam.screen_to_world(VP, 100.0, 100.0);
        cam.pan_by(30.0, -20.0);
        let (sx, sy) = cam.world_to_screen(VP, point);
        assert!(
            (sx - 130.0).abs() < 1e-6 && (sy - 80.0).abs() < 1e-6,
            "{sx} {sy}"
        );
    }

    #[test]
    fn pan_wraps_x_and_clamps_y() {
        let mut cam = Camera {
            center: WorldPoint { x: 0.01, y: 0.5 },
            zoom: 0.0,
        };
        cam.pan_by(WORLD_TILE_SIZE * 0.02, -WORLD_TILE_SIZE * 2.0);
        assert!((cam.center.x - 0.99).abs() < 1e-12, "{cam:?}");
        assert_eq!(cam.center.y, 1.0);
    }

    #[test]
    fn fit_contains_bounds_inside_padding() {
        let padding = 40.0;
        let cases = [
            LngLatBounds {
                west: 5.0,
                south: 51.0,
                east: 11.0,
                north: 55.0,
            },
            LngLatBounds {
                west: -0.2,
                south: 51.4,
                east: 0.1,
                north: 51.6,
            },
            LngLatBounds {
                west: -120.0,
                south: -40.0,
                east: 150.0,
                north: 70.0,
            },
            LngLatBounds {
                west: 8.50,
                south: 52.02,
                east: 8.56,
                north: 52.05,
            },
        ];
        for bounds in cases {
            let cam = Camera::fit(bounds, VP, padding, LIMITS);
            let corners = [
                LngLat {
                    lng: bounds.west,
                    lat: bounds.north,
                },
                LngLat {
                    lng: bounds.east,
                    lat: bounds.south,
                },
            ];
            for corner in corners {
                let (x, y) = cam.world_to_screen(VP, project(corner));
                assert!(
                    x >= padding - 1e-6 && x <= VP.width - padding + 1e-6,
                    "{bounds:?} x {x}"
                );
                assert!(
                    y >= padding - 1e-6 && y <= VP.height - padding + 1e-6,
                    "{bounds:?} y {y}"
                );
            }
        }
    }

    #[test]
    fn fit_fills_the_tighter_axis() {
        let bounds = LngLatBounds {
            west: 5.0,
            south: 51.0,
            east: 11.0,
            north: 55.0,
        };
        let cam = Camera::fit(bounds, VP, 0.0, LIMITS);
        let (left, top) = cam.world_to_screen(
            VP,
            project(LngLat {
                lng: 5.0,
                lat: 55.0,
            }),
        );
        let (right, bottom) = cam.world_to_screen(
            VP,
            project(LngLat {
                lng: 11.0,
                lat: 51.0,
            }),
        );
        let fills_x = (right - left - VP.width).abs() < 1e-6;
        let fills_y = (bottom - top - VP.height).abs() < 1e-6;
        assert!(fills_x || fills_y, "{left} {top} {right} {bottom}");
    }

    #[test]
    fn fit_of_a_point_uses_max_zoom() {
        let bounds = LngLatBounds {
            west: 8.5,
            south: 52.0,
            east: 8.5,
            north: 52.0,
        };
        let cam = Camera::fit(bounds, VP, 20.0, LIMITS);
        assert_eq!(cam.zoom, LIMITS.max);
    }

    #[test]
    fn animation_starts_at_from_and_ends_at_to() {
        let start = Instant::now();
        let anim = CameraAnimation {
            from: Camera {
                center: WorldPoint { x: 0.2, y: 0.3 },
                zoom: 4.0,
            },
            to: Camera {
                center: WorldPoint { x: 0.6, y: 0.4 },
                zoom: 12.0,
            },
            start,
            duration: Duration::from_millis(400),
        };
        let (first, done) = anim.sample(start);
        assert_eq!((first, done), (anim.from, false));
        let (mid, done) = anim.sample(start + Duration::from_millis(200));
        assert!(!done);
        assert!(
            (mid.zoom - 8.0).abs() < 1e-9,
            "zoom is linear: {}",
            mid.zoom
        );
        assert!(mid.center.x > 0.4, "centre eases out: {}", mid.center.x);
        assert_eq!(
            anim.sample(start + Duration::from_millis(400)),
            (anim.to, true)
        );
    }

    #[test]
    fn animation_crosses_the_antimeridian_the_short_way() {
        let start = Instant::now();
        let anim = CameraAnimation {
            from: Camera {
                center: WorldPoint { x: 0.95, y: 0.5 },
                zoom: 3.0,
            },
            to: Camera {
                center: WorldPoint { x: 0.05, y: 0.5 },
                zoom: 3.0,
            },
            start,
            duration: Duration::from_millis(100),
        };
        for ms in 1..100 {
            let (cam, _) = anim.sample(start + Duration::from_millis(ms));
            assert!(
                cam.center.x >= 0.95 || cam.center.x <= 0.05,
                "{ms} ms: {}",
                cam.center.x
            );
        }
    }
}
