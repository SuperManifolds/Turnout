//! Which tiles of a raster source cover the viewport, and where each one goes
//! on screen. Levels follow `MapLibre` GL's raster rule, so a 512 px source uses
//! `round(zoom)` and a 256 px source `round(zoom + 1)`.

use crate::map_camera::{Camera, Viewport};
use crate::web_mercator::{LngLatBounds, Rect, WORLD_TILE_SIZE, project_bounds};

/// Deepest tile level any source is asked for. Keeps `x` and `y` of children
/// inside `u32`.
pub const MAX_TILE_ZOOM: u8 = 30;

/// Tile edges are snapped to this fraction of a logical pixel. Every edge is
/// then a multiple of a power of two well inside `f64`'s exact range, so the
/// right edge of one tile (`x + w`) equals the left edge of its neighbour bit
/// for bit and quadrant midpoints stay exact.
const EDGE_STEPS_PER_PX: f64 = 256.0;

/// One slippy-map tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    /// The tile one level up that contains this one.
    #[must_use]
    pub fn parent(&self) -> Option<TileId> {
        self.ancestor(1)
    }

    /// The tile `levels` levels up that contains this one. `ancestor(0)` is the
    /// tile itself.
    #[must_use]
    pub fn ancestor(&self, levels: u8) -> Option<TileId> {
        (levels <= self.z).then(|| TileId {
            z: self.z - levels,
            x: self.x >> levels,
            y: self.y >> levels,
        })
    }

    /// The four tiles one level down, in the order top-left, top-right,
    /// bottom-left, bottom-right. Only valid below [`MAX_TILE_ZOOM`].
    #[must_use]
    pub fn children(&self) -> [TileId; 4] {
        let (z, x, y) = (self.z + 1, self.x * 2, self.y * 2);
        [
            TileId { z, x, y },
            TileId { z, x: x + 1, y },
            TileId { z, x, y: y + 1 },
            TileId {
                z,
                x: x + 1,
                y: y + 1,
            },
        ]
    }
}

/// The tiling of one raster source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileGrid {
    /// Logical size a tile is drawn at when its level matches the zoom exactly:
    /// 512 for ORM, 256 for group servers and the base map.
    pub logical_size: f64,
    pub min_zoom: u8,
    /// Deepest level the source serves. Deeper zooms draw this level scaled up.
    pub max_native_zoom: u8,
    /// Area the source has data for. Tiles outside it are not requested.
    pub bounds: Option<LngLatBounds>,
}

/// How a fractional zoom picks a tile level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelPolicy {
    /// Nearest level: tiles show at 0.71x to 1.41x of their logical size.
    Round,
    /// Level below: tiles show at 1x to 2x, never shrunk, so fewer are needed.
    Floor,
}

/// A tile placed on screen. `id.x` is wrapped onto the primary world copy, so the
/// same id can appear more than once when world copies are visible.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub id: TileId,
    pub rect: Rect,
}

/// The tile level `grid` uses at `zoom`, clamped to the levels it serves.
#[must_use]
pub fn tile_level(zoom: f64, grid: &TileGrid, policy: LevelPolicy) -> u8 {
    let raw = zoom + (WORLD_TILE_SIZE / grid.logical_size).log2();
    let level = match policy {
        LevelPolicy::Round => raw.round(),
        LevelPolicy::Floor => raw.floor(),
    };
    let max = grid.max_native_zoom.min(MAX_TILE_ZOOM);
    level.clamp(f64::from(grid.min_zoom.min(max)), f64::from(max)) as u8
}

/// The tiles covering the viewport, sorted by distance from its centre.
#[must_use]
pub fn cover(cam: &Camera, vp: Viewport, grid: &TileGrid, policy: LevelPolicy) -> Vec<Placed> {
    let z = tile_level(cam.zoom, grid, policy);
    let tiles = 1u32 << z;
    let n = f64::from(tiles);
    let tile_px = cam.world_size() / n;
    let centre = (cam.center.x * n, cam.center.y * n);
    let half = (vp.width / 2.0 / tile_px, vp.height / 2.0 / tile_px);

    let columns = span(centre.0 - half.0, centre.0 + half.0);
    let rows = span(centre.1 - half.1, centre.1 + half.1);
    let rows = rows.0.max(0)..rows.1.min(i64::from(tiles));
    let data = grid.bounds.map(|b| tile_range(b, n));

    let edge = |index: i64, centre: f64, extent: f64| {
        snap(extent / 2.0 + (index as f64 - centre) * tile_px)
    };
    let mut placed: Vec<Placed> = rows
        .flat_map(|row| (columns.0..columns.1).map(move |column| (column, row)))
        .filter_map(|(column, row)| {
            let id = TileId {
                z,
                x: column.rem_euclid(i64::from(tiles)) as u32,
                y: row as u32,
            };
            if data.is_some_and(|range| !range.contains(id)) {
                return None;
            }
            let rect = Rect::from_edges(
                edge(column, centre.0, vp.width),
                edge(row, centre.1, vp.height),
                edge(column + 1, centre.0, vp.width),
                edge(row + 1, centre.1, vp.height),
            );
            Some(Placed { id, rect })
        })
        .collect();

    let (cx, cy) = (vp.width / 2.0, vp.height / 2.0);
    let distance = |p: &Placed| {
        let dx = p.rect.x + p.rect.w / 2.0 - cx;
        let dy = p.rect.y + p.rect.h / 2.0 - cy;
        dx * dx + dy * dy
    };
    placed.sort_by(|a, b| {
        distance(a)
            .total_cmp(&distance(b))
            .then(a.rect.x.total_cmp(&b.rect.x))
    });
    placed
}

/// Upper bound on the number of tiles [`cover`] returns for this viewport at any
/// zoom where the level is not clamped up to `grid.min_zoom`:
/// `(ceil(W / Dmin) + 1) * (ceil(H / Dmin) + 1)`, where `Dmin` is the smallest
/// size a tile is drawn at under `policy`.
#[must_use]
pub fn worst_case_count(vp: Viewport, grid: &TileGrid, policy: LevelPolicy) -> usize {
    let smallest = match policy {
        LevelPolicy::Round => grid.logical_size / std::f64::consts::SQRT_2,
        LevelPolicy::Floor => grid.logical_size,
    };
    let along = |extent: f64| (extent / smallest).ceil() as usize + 1;
    along(vp.width) * along(vp.height)
}

/// Integer tile indices whose cells intersect `start..end` (in tile units).
fn span(start: f64, end: f64) -> (i64, i64) {
    (start.floor() as i64, end.ceil() as i64)
}

fn snap(v: f64) -> f64 {
    (v * EDGE_STEPS_PER_PX).round() / EDGE_STEPS_PER_PX
}

/// The part of the world a source has data for, in tile units at one level.
#[derive(Debug, Clone, Copy)]
struct TileRange {
    west: f64,
    north: f64,
    east: f64,
    south: f64,
}

impl TileRange {
    /// A point or line on a tile edge draws into both adjacent cells.
    fn contains(&self, id: TileId) -> bool {
        let (x, y) = (f64::from(id.x), f64::from(id.y));
        let overlaps = |cell: f64, start: f64, end: f64| {
            if start == end {
                cell <= start && start <= cell + 1.0
            } else {
                cell < end && cell + 1.0 > start
            }
        };
        overlaps(x, self.west, self.east) && overlaps(y, self.north, self.south)
    }
}

fn tile_range(bounds: LngLatBounds, n: f64) -> TileRange {
    let (north_west, south_east) = project_bounds(bounds);
    TileRange {
        west: north_west.x * n,
        north: north_west.y * n,
        east: south_east.x * n,
        south: south_east.y * n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::latlon_to_tile_xy;
    use crate::web_mercator::{LngLat, WorldPoint, project};
    use std::collections::HashSet;

    const ORM: TileGrid = TileGrid {
        logical_size: 512.0,
        min_zoom: 0,
        max_native_zoom: 19,
        bounds: None,
    };
    const RASTER_256: TileGrid = TileGrid {
        logical_size: 256.0,
        min_zoom: 0,
        max_native_zoom: 22,
        bounds: None,
    };
    /// The five screens of the map-widget memory table, in logical pixels.
    const SCREENS: [Viewport; 5] = [
        Viewport {
            width: 1920.0,
            height: 1080.0,
        },
        Viewport {
            width: 1512.0,
            height: 982.0,
        },
        Viewport {
            width: 1920.0,
            height: 1080.0,
        },
        Viewport {
            width: 2560.0,
            height: 1440.0,
        },
        Viewport {
            width: 2560.0,
            height: 1440.0,
        },
    ];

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

    fn camera_at(lng: f64, lat: f64, zoom: f64) -> Camera {
        Camera {
            center: project(LngLat { lng, lat }),
            zoom,
        }
    }

    fn ids(placed: &[Placed]) -> HashSet<TileId> {
        placed.iter().map(|p| p.id).collect()
    }

    #[test]
    fn tile_level_matches_maplibre_raster_rule() {
        assert_eq!(tile_level(14.4, &ORM, LevelPolicy::Round), 14);
        assert_eq!(tile_level(14.4, &RASTER_256, LevelPolicy::Round), 15);
        assert_eq!(tile_level(14.6, &ORM, LevelPolicy::Round), 15);
        assert_eq!(tile_level(14.6, &RASTER_256, LevelPolicy::Round), 16);
        assert_eq!(tile_level(14.6, &ORM, LevelPolicy::Floor), 14);
        assert_eq!(tile_level(14.6, &RASTER_256, LevelPolicy::Floor), 15);
    }

    #[test]
    fn tile_level_clamps_to_grid() {
        assert_eq!(tile_level(21.0, &ORM, LevelPolicy::Round), 19);
        let grid = TileGrid {
            min_zoom: 3,
            ..RASTER_256
        };
        assert_eq!(tile_level(0.2, &grid, LevelPolicy::Floor), 3);
        assert_eq!(tile_level(-4.0, &ORM, LevelPolicy::Round), 0);
    }

    #[test]
    fn cover_of_whole_world_at_zoom_one() {
        let cam = Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom: 1.0,
        };
        let vp = Viewport {
            width: 1024.0,
            height: 1024.0,
        };
        let mut placed = cover(&cam, vp, &ORM, LevelPolicy::Round);
        placed.sort_by_key(|p| (p.id.y, p.id.x));
        let expected = [
            Placed {
                id: TileId { z: 1, x: 0, y: 0 },
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 512.0,
                    h: 512.0,
                },
            },
            Placed {
                id: TileId { z: 1, x: 1, y: 0 },
                rect: Rect {
                    x: 512.0,
                    y: 0.0,
                    w: 512.0,
                    h: 512.0,
                },
            },
            Placed {
                id: TileId { z: 1, x: 0, y: 1 },
                rect: Rect {
                    x: 0.0,
                    y: 512.0,
                    w: 512.0,
                    h: 512.0,
                },
            },
            Placed {
                id: TileId { z: 1, x: 1, y: 1 },
                rect: Rect {
                    x: 512.0,
                    y: 512.0,
                    w: 512.0,
                    h: 512.0,
                },
            },
        ];
        assert_eq!(placed, expected);
    }

    #[test]
    fn cover_of_fixed_viewport_on_tile_corner() {
        // Centred on the corner shared by z14 tiles (8580, 5396) and (8581, 5397),
        // a 1024 x 512 viewport at zoom 14 holds two whole 512 px columns and
        // two half rows.
        let n = f64::from(1u32 << 14);
        let cam = Camera {
            center: WorldPoint {
                x: 8581.0 / n,
                y: 5397.0 / n,
            },
            zoom: 14.0,
        };
        let vp = Viewport {
            width: 1024.0,
            height: 512.0,
        };
        let mut placed = cover(&cam, vp, &ORM, LevelPolicy::Round);
        placed.sort_by_key(|p| (p.id.y, p.id.x));
        let tile = |x: u32, y: u32, left: f64, top: f64| Placed {
            id: TileId { z: 14, x, y },
            rect: Rect {
                x: left,
                y: top,
                w: 512.0,
                h: 512.0,
            },
        };
        let expected = [
            tile(8580, 5396, 0.0, -256.0),
            tile(8581, 5396, 512.0, -256.0),
            tile(8580, 5397, 0.0, 256.0),
            tile(8581, 5397, 512.0, 256.0),
        ];
        assert_eq!(placed, expected);
    }

    #[test]
    fn cover_of_default_view_matches_geo_tile_math() {
        // The app's default view (8.534, 52.033, zoom 14) in an 800 x 600 map.
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
        };
        for (grid, zoom) in [
            (ORM, 14.0),
            (RASTER_256, 14.0),
            (ORM, 14.3),
            (RASTER_256, 13.7),
        ] {
            let cam = camera_at(8.534, 52.033, zoom);
            let z = tile_level(zoom, &grid, LevelPolicy::Round);
            let corner = |x: f64, y: f64| {
                let p = crate::web_mercator::unproject(cam.screen_to_world(vp, x, y));
                latlon_to_tile_xy(p.lat, p.lng, z)
            };
            let (x0, y0) = corner(0.0, 0.0);
            let (x1, y1) = corner(vp.width - 1e-6, vp.height - 1e-6);
            let expected: HashSet<TileId> = (y0..=y1)
                .flat_map(|y| (x0..=x1).map(move |x| TileId { z, x, y }))
                .collect();
            assert_eq!(
                ids(&cover(&cam, vp, &grid, LevelPolicy::Round)),
                expected,
                "zoom {zoom}"
            );
        }
    }

    #[test]
    fn cover_never_exceeds_worst_case() {
        let mut rng = SplitMix(3);
        for vp in SCREENS {
            for policy in [LevelPolicy::Round, LevelPolicy::Floor] {
                for grid in [ORM, RASTER_256] {
                    let bound = worst_case_count(vp, &grid, policy);
                    for _ in 0..500 {
                        let cam = Camera {
                            center: WorldPoint {
                                x: rng.next(),
                                y: rng.range(0.2, 0.8),
                            },
                            zoom: rng.range(1.0, 21.0),
                        };
                        let count = cover(&cam, vp, &grid, policy).len();
                        assert!(
                            count <= bound,
                            "{count} > {bound} for {cam:?} {vp:?} {policy:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn worst_case_count_matches_memory_table() {
        let a = SCREENS[0];
        assert_eq!(worst_case_count(a, &ORM, LevelPolicy::Round), 28);
        assert_eq!(worst_case_count(a, &ORM, LevelPolicy::Floor), 20);
        assert_eq!(worst_case_count(SCREENS[1], &ORM, LevelPolicy::Floor), 12);
        assert_eq!(
            worst_case_count(SCREENS[1], &RASTER_256, LevelPolicy::Floor),
            35
        );
        assert_eq!(worst_case_count(SCREENS[3], &ORM, LevelPolicy::Round), 45);
        assert_eq!(
            worst_case_count(SCREENS[3], &RASTER_256, LevelPolicy::Floor),
            77
        );
    }

    #[test]
    fn cover_is_sorted_centre_out() {
        let vp = SCREENS[1];
        let cam = camera_at(8.534, 52.033, 14.37);
        let placed = cover(&cam, vp, &RASTER_256, LevelPolicy::Round);
        let distances: Vec<f64> = placed
            .iter()
            .map(|p| {
                let dx = p.rect.x + p.rect.w / 2.0 - vp.width / 2.0;
                let dy = p.rect.y + p.rect.h / 2.0 - vp.height / 2.0;
                dx * dx + dy * dy
            })
            .collect();
        assert!(distances.windows(2).all(|w| w[0] <= w[1]), "{distances:?}");
        let middle = placed[0].rect;
        assert!(middle.x <= vp.width / 2.0 && middle.right() >= vp.width / 2.0);
        assert!(middle.y <= vp.height / 2.0 && middle.bottom() >= vp.height / 2.0);
    }

    #[test]
    fn neighbours_share_edges_bit_exactly() {
        let mut rng = SplitMix(5);
        for _ in 0..300 {
            let cam = Camera {
                center: WorldPoint {
                    x: rng.next(),
                    y: rng.range(0.2, 0.8),
                },
                zoom: rng.range(1.0, 21.0),
            };
            for grid in [ORM, RASTER_256] {
                let placed = cover(&cam, SCREENS[3], &grid, LevelPolicy::Round);
                let mut by_row: Vec<Rect> = placed.iter().map(|p| p.rect).collect();
                by_row.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
                for pair in by_row.windows(2).filter(|w| w[0].y == w[1].y) {
                    assert_eq!(pair[0].x + pair[0].w, pair[1].x, "{cam:?}");
                }
                let mut by_column = by_row;
                by_column.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
                for pair in by_column.windows(2).filter(|w| w[0].x == w[1].x) {
                    assert_eq!(pair[0].y + pair[0].h, pair[1].y, "{cam:?}");
                }
            }
        }
    }

    #[test]
    fn x_wraps_onto_world_copies() {
        let cam = Camera {
            center: WorldPoint { x: 0.0, y: 0.5 },
            zoom: 2.0,
        };
        let vp = Viewport {
            width: 1024.0,
            height: 256.0,
        };
        let placed = cover(&cam, vp, &ORM, LevelPolicy::Round);
        let mut row: Vec<(f64, u32)> = placed
            .iter()
            .filter(|p| p.id.y == 1)
            .map(|p| (p.rect.x, p.id.x))
            .collect();
        row.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(row, vec![(0.0, 3), (512.0, 0)]);
        let cam = Camera {
            center: WorldPoint { x: 0.0, y: 0.5 },
            zoom: 1.0,
        };
        let vp = Viewport {
            width: 2048.0,
            height: 512.0,
        };
        let placed = cover(&cam, vp, &ORM, LevelPolicy::Round);
        let copies = placed
            .iter()
            .filter(|p| p.id == TileId { z: 1, x: 0, y: 0 })
            .count();
        assert_eq!(copies, 2, "two world copies of the same tile");
    }

    #[test]
    fn y_stays_inside_the_world() {
        let cam = Camera {
            center: WorldPoint { x: 0.5, y: 0.0 },
            zoom: 3.0,
        };
        let placed = cover(&cam, SCREENS[0], &ORM, LevelPolicy::Round);
        assert_ne!(placed.len(), 0);
        assert!(
            placed
                .iter()
                .all(|p| p.id.y < 8 && p.rect.y >= SCREENS[0].height / 2.0)
        );
    }

    #[test]
    fn a_point_at_zero_longitude_and_latitude_covers_all_touching_tiles() {
        let grid = TileGrid {
            bounds: Some(LngLatBounds {
                west: 0.,
                south: 0.,
                east: 0.,
                north: 0.,
            }),
            ..RASTER_256
        };
        let placed = cover(
            &camera_at(0., 0., 2.),
            SCREENS[0],
            &grid,
            LevelPolicy::Round,
        );
        assert_eq!(
            ids(&placed),
            HashSet::from([(3, 3), (3, 4), (4, 3), (4, 4)].map(|(x, y)| TileId { z: 3, x, y }))
        );
    }

    #[test]
    fn cells_outside_bounds_are_skipped() {
        let bounds = LngLatBounds {
            west: 8.52,
            south: 52.025,
            east: 8.54,
            north: 52.04,
        };
        let grid = TileGrid {
            bounds: Some(bounds),
            ..RASTER_256
        };
        let cam = camera_at(8.534, 52.033, 14.0);
        let vp = SCREENS[0];
        let all = cover(&cam, vp, &RASTER_256, LevelPolicy::Round);
        let inside = cover(&cam, vp, &grid, LevelPolicy::Round);
        assert!(
            !inside.is_empty() && inside.len() < all.len(),
            "{} of {}",
            inside.len(),
            all.len()
        );
        let (x0, y0) = latlon_to_tile_xy(bounds.north, bounds.west, 15);
        let (x1, y1) = latlon_to_tile_xy(bounds.south, bounds.east, 15);
        for p in &inside {
            assert!(
                (x0..=x1).contains(&p.id.x) && (y0..=y1).contains(&p.id.y),
                "{p:?}"
            );
        }
        assert_eq!(inside.len() as u32, (x1 - x0 + 1) * (y1 - y0 + 1));
    }

    #[test]
    fn tile_family() {
        let t = TileId { z: 5, x: 17, y: 9 };
        assert_eq!(t.parent(), Some(TileId { z: 4, x: 8, y: 4 }));
        assert_eq!(t.ancestor(0), Some(t));
        assert_eq!(t.ancestor(5), Some(TileId { z: 0, x: 0, y: 0 }));
        assert_eq!(t.ancestor(6), None);
        assert!(t.children().iter().all(|c| c.parent() == Some(t)));
        assert_eq!(TileId { z: 0, x: 0, y: 0 }.parent(), None);
    }
}
